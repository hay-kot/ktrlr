//! Session sharing, host side, over the socket: a test guest built on the share crate pairs with the code a share made, asks to
//! join, and reads one conversation of a daemon whose agent is a stub. The code server runs in this process on 127.0.0.1 and the
//! endpoints bind loopback with no relay (`DaemonOptions::share_loopback`), so nothing leaves the machine. The share timers read a
//! clock the test moves.

#![cfg(unix)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use core_client::types::{KeysResult, Labels, ReadResult, RunSpec, SendOptions, SendResult, Terminal};
use core_client::watch::Change;
use ktrlr_daemon::{ChangeStream, Daemon, DaemonOptions, Terminals};
use ktrlr_proto::{ErrorKind, Paths, RpcError};
use serde_json::{Value, json};
use share::wire::{EndReason, GuestMsg, HostMsg, PROTOCOL_VERSION, Row, RowKind};
use share::{Code, EndpointConfig, Link, LinkError, Mailbox, ShareEndpoint, WsMailbox, pairing};
use share_mailbox::{MailboxConfig, MailboxServer, RateKey, RateLimit, websocket_builder};
use test_support::wait_for;

mod common;
use common::Conn;

/// A core in memory: it starts and lists terminals, which is all the sessions here ask of it.
#[derive(Default)]
struct Fake {
    next: Mutex<u32>,
    terminals: Mutex<BTreeMap<String, Terminal>>,
    watchers: Mutex<Vec<Sender<Vec<Change>>>>,
}

struct Stream(Receiver<Vec<Change>>);

impl ChangeStream for Stream {
    fn next(&mut self) -> Vec<Change> {
        self.0.recv().unwrap_or_else(|_| vec![Change::Closed])
    }
}

fn missing(terminal: &str) -> RpcError {
    RpcError::new(ErrorKind::NotFound, format!("no terminal {terminal}"))
}

impl Terminals for Fake {
    fn run(&self, spec: &RunSpec) -> Result<String, RpcError> {
        let mut next = self.next.lock().unwrap();
        *next += 1;
        let address = format!("t{next}");
        let terminal =
            Terminal { address: address.clone(), state: "live".into(), cwd: spec.cwd.clone().unwrap_or_default(), argv: spec.argv.clone(), labels: spec.labels.clone(), ..Terminal::default() };
        self.terminals.lock().unwrap().insert(address.clone(), terminal);
        Ok(address)
    }

    fn list(&self, labels: &Labels, all: bool) -> Result<Vec<Terminal>, RpcError> {
        let terminals = self.terminals.lock().unwrap();
        Ok(terminals.values().filter(|t| (all || t.state == "live") && labels.iter().all(|(k, v)| t.labels.get(k) == Some(v))).cloned().collect())
    }

    fn read(&self, terminal: &str, _lines: usize) -> Result<ReadResult, RpcError> {
        self.terminals.lock().unwrap().get(terminal).ok_or_else(|| missing(terminal))?;
        Ok(ReadResult { text: String::new(), complete: true, how: "screen".into(), why: None })
    }

    fn send(&self, terminal: &str, _text: &str, _options: &SendOptions) -> Result<SendResult, RpcError> {
        self.terminals.lock().unwrap().get(terminal).ok_or_else(|| missing(terminal))?;
        Ok(SendResult { turn: 1, status: Some("working".into()), started: Some(true), wait: None })
    }

    fn keys(&self, _terminal: &str, _keys: &[&str]) -> Result<KeysResult, RpcError> {
        Ok(KeysResult { turn: 1, status: None })
    }

    fn kill(&self, terminal: &str) -> Result<(), RpcError> {
        self.terminals.lock().unwrap().remove(terminal).map(|_| ()).ok_or_else(|| missing(terminal))
    }

    fn label(&self, terminal: &str, labels: &Labels) -> Result<(), RpcError> {
        let mut terminals = self.terminals.lock().unwrap();
        let t = terminals.get_mut(terminal).ok_or_else(|| missing(terminal))?;
        for (key, value) in labels {
            if value.is_empty() {
                t.labels.remove(key);
            } else {
                t.labels.insert(key.clone(), value.clone());
            }
        }
        Ok(())
    }

    fn watch(&self) -> Result<Box<dyn ChangeStream>, RpcError> {
        let (tx, rx) = channel();
        self.watchers.lock().unwrap().push(tx);
        Ok(Box::new(Stream(rx)))
    }
}

/// A claude that speaks the stream-json protocol for one turn: it asks to run a Write, and answers done when allowed. It logs every
/// line it reads to `<path>.in`, so a test sees what reached the agent.
const STUB_CLAUDE: &str = r#"#!/bin/sh
printf '%s\n' '{"type":"system","subtype":"init","session_id":"stub"}'
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$0.in"
  case "$line" in
    *'"type":"user"'*)
      printf '%s\n' '{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"toolu_1","name":"Write","input":{"file_path":"a.txt"}}]}}'
      printf '%s\n' '{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Write","input":{"file_path":"a.txt"},"tool_use_id":"toolu_1"}}' ;;
    *'"behavior":"allow"'*)
      printf '%s\n' '{"type":"user","message":{"role":"user","content":[{"tool_use_id":"toolu_1","type":"tool_result","content":"written","is_error":false}]}}'
      printf '%s\n' '{"type":"assistant","message":{"id":"m2","content":[{"type":"text","text":"done"}]}}'
      printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"done"}' ;;
  esac
done
"#;

const T0: u64 = 1_800_000_000_000;
const MINUTE: u64 = 60_000;
const HOUR: u64 = 60 * MINUTE;

/// The code server and the tokio runtime the test guests run on.
struct World {
    rt: Arc<tokio::runtime::Runtime>,
    code_server: String,
    /// While false, the code server takes connections and answers none: a slow server.
    gate: tokio::sync::watch::Sender<bool>,
}

impl World {
    fn start() -> World {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let code_server = format!("ws://{}", listener.local_addr().unwrap());
        // One test makes dozens of shares from one address: the defaults would turn the later ones away.
        let config = MailboxConfig { max_plates_per_key: 256, rate: RateLimit { burst: 10_000, ..RateLimit::default() }, ..MailboxConfig::default() };
        let (gate, open) = tokio::sync::watch::channel(true);
        rt.spawn(accept_loop(listener, MailboxServer::new(config), open));
        World { rt: Arc::new(rt), code_server, gate }
    }

    fn hold_the_code_server(&self) {
        self.gate.send_replace(false);
    }

    fn release_the_code_server(&self) {
        self.gate.send_replace(true);
    }
}

/// Admits each connection by its peer address, upgrades it by the admission's deadline and hands it to the server.
async fn accept_loop(listener: tokio::net::TcpListener, server: MailboxServer, mut gate: tokio::sync::watch::Receiver<bool>) {
    loop {
        let Ok((stream, peer)) = listener.accept().await else { continue };
        let _ = gate.wait_for(|open| *open).await;
        let Ok(admission) = server.admit(RateKey::new(peer.ip())) else { continue };
        let server = server.clone();
        tokio::spawn(async move {
            if let Ok(Ok((_request, ws))) = tokio::time::timeout_at(admission.handshake_deadline(), websocket_builder().accept(stream)).await {
                server.run_connection(ws, admission).await;
            }
        });
    }
}

struct Host {
    dir: tempfile::TempDir,
    paths: Paths,
    daemon: Daemon,
    fake: Arc<Fake>,
    clock: Arc<AtomicU64>,
    world: World,
    /// Endpoints the daemon was seen to close to the end.
    closed_seen: AtomicUsize,
}

impl Host {
    fn start() -> Host {
        Self::start_with(true)
    }

    fn start_with(sharing: bool) -> Host {
        Self::start_stub(sharing, STUB_CLAUDE)
    }

    fn start_stub(sharing: bool, stub: &str) -> Host {
        let world = World::start();
        let dir = common::socket_tempdir("kh");
        let paths = Paths::under(dir.path());
        for folder in [&paths.run_dir, &paths.data_home, &paths.config_home.join("workspaces/cv")] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(paths.config_home.join("workspaces/cv/agent-workspace.yaml"), "version: 7\nname: Cv\n").unwrap();
        executable(&paths.config_home.join("bin/claude"), stub);
        executable(&paths.config_home.join("bin/pi"), "#!/bin/sh\nwhile IFS= read -r line; do :; done\n");
        write_config(&paths, &world.code_server, sharing);

        let fake = Arc::new(Fake::default());
        let clock = Arc::new(AtomicU64::new(T0));
        let mut options = DaemonOptions::new(paths.clone());
        options.terminals = Some(fake.clone());
        options.claude_config_dir = Some(paths.data_home.join("claude"));
        options.codex_home = Some(paths.data_home.join("codex"));
        options.pi_sessions_dir = Some(paths.data_home.join("pi/sessions"));
        options.gh_program = paths.data_home.join("fake-gh");
        options.curl_program = paths.data_home.join("fake-curl");
        options.tea_config = paths.data_home.join("tea.yml");
        options.file_events = false;
        options.share_loopback = true;
        let ticking = Arc::clone(&clock);
        options.share_clock = Some(Arc::new(move || ticking.load(Ordering::SeqCst)));
        let daemon = Daemon::open(options).unwrap();
        common::serve(&daemon, &paths);
        Host { dir, paths, daemon, fake, clock, world, closed_seen: AtomicUsize::new(0) }
    }

    fn conn(&self) -> Conn {
        Conn::greeted(&self.paths.socket)
    }

    fn set_sharing(&self, enabled: bool) {
        write_config(&self.paths, &self.world.code_server, enabled);
    }

    fn set_clock(&self, ms: u64) {
        self.clock.store(ms, Ordering::SeqCst);
        self.daemon.tick_shares();
    }

    /// A conversation-view session whose stub agent waits for an answer to its Write.
    fn chat(&self, conn: &mut Conn, name: &str, prompt: &str) -> String {
        let created = conn.call("session.create", json!({"name": name, "workspace": "local/workspace/personal:cv", "prompt": prompt})).unwrap();
        let id = bare(created["id"].as_str().unwrap()).to_owned();
        conversation_until(conn, &id, |v| v["status"] == "blocked");
        id
    }

    fn answer(&self, conn: &mut Conn, session: &str) {
        conn.call("conversation.answer", json!({"session": session, "request": "r1", "allow": true})).unwrap();
        conversation_until(conn, session, |v| v["status"] == "idle");
    }

    /// The share engine is gone and its endpoint was closed to the end, not only dropped.
    fn wait_engine_closed(&self) {
        wait_for("the engine closes with the last share", || !self.daemon.share_engine_open());
        let seen = self.closed_seen.load(Ordering::SeqCst);
        wait_for("the endpoint closes to the end", || self.daemon.share_endpoints_closed() > seen);
        self.closed_seen.store(seen + 1, Ordering::SeqCst);
    }

    /// Sends a host message and waits until the agent has read it. What a guest sent before it would have reached the agent first.
    fn marker(&self, conn: &mut Conn, session: &str, text: &str) {
        conn.call("conversation.send", json!({"session": session, "text": text})).unwrap();
        wait_for("the agent reads the host's message", || self.agent_input().contains(text));
    }

    /// What the stub agent has read, as lines.
    fn agent_input(&self) -> String {
        std::fs::read_to_string(self.paths.config_home.join("bin/claude.in")).unwrap_or_default()
    }

    /// A guest pairs with the share's code, dials and says hello. Returns it with the id the host gave it.
    fn join(&self, conn: &mut Conn, share: &Value, name: &str) -> (Guest, u8) {
        let id = share["id"].as_str().unwrap();
        let mut guest = Guest::pair(&self.world, share["code"].as_str().unwrap(), name);
        // The code goes from the share once the host finished pairing, which is after it let the guest's endpoint in.
        share_until(conn, id, |v| v["code"].is_null());
        guest.hello();
        let seen = share_until(conn, id, |v| v["guests"].as_array().unwrap().iter().any(|g| g["name"] == name));
        let asked = seen["guests"].as_array().unwrap().iter().find(|g| g["name"] == name).unwrap();
        assert_eq!(asked["state"], "requesting", "{seen}");
        assert_eq!(asked["words"], json!(guest.words), "the host shows the words the guest sees: {seen}");
        (guest, asked["id"].as_u64().unwrap() as u8)
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.daemon.stop();
        // The daemon holds the fake, and the fake holds the senders of the daemon's watch streams: closing them lets the daemon drop.
        self.fake.watchers.lock().unwrap().clear();
        let _ = &self.dir;
    }
}

fn write_config(paths: &Paths, code_server: &str, sharing: bool) {
    // The Drive watch publishes at times of its own; a root whose parent is missing keeps it quiet.
    let unwatched = paths.run_dir.join("no-such-parent/drive");
    let agents = json!({"default": "claude", "profiles": {"claude": {"command": paths.config_home.join("bin/claude")}, "pi": {"command": paths.config_home.join("bin/pi")}}, "open_in": {"claude": "conversation"}});
    let config = json!({"drive": {"root": unwatched}, "agents": agents, "share": {"enabled": sharing, "code_server": code_server}});
    std::fs::write(paths.config_home.join("daemon.json"), config.to_string()).unwrap();
}

fn executable(path: &std::path::Path, text: &str) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    path.to_owned()
}

fn bare(id: &str) -> &str {
    id.strip_prefix("local/").unwrap_or(id)
}

fn kind(error: &Value) -> &str {
    error["data"]["kind"].as_str().unwrap()
}

fn conversation_until(conn: &mut Conn, session: &str, mut pick: impl FnMut(&Value) -> bool) -> Value {
    test_support::wait_for_some("the conversation matches", || {
        let view = conn.call("conversation.show", json!({"session": session})).unwrap();
        pick(&view).then_some(view)
    })
}

fn item_ids(conn: &mut Conn, session: &str) -> BTreeSet<String> {
    let view = conn.call("conversation.show", json!({"session": session})).unwrap();
    view["items"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap().to_owned()).collect()
}

fn share_until(conn: &mut Conn, share: &str, mut pick: impl FnMut(&Value) -> bool) -> Value {
    test_support::wait_for_some("the share matches", || {
        let view = conn.call("share.show", json!({"share": share})).unwrap();
        pick(&view).then_some(view)
    })
}

fn guest_state(conn: &mut Conn, share: &str, guest: u8) -> Value {
    let view = conn.call("share.show", json!({"share": share})).unwrap();
    view["guests"].as_array().unwrap().iter().find(|g| g["id"] == guest).unwrap()["state"].clone()
}

/// A guest on the share crate: its own endpoint, paired through the code server, speaking the wire protocol over the link.
struct Guest {
    rt: Arc<tokio::runtime::Runtime>,
    endpoint: ShareEndpoint,
    host: share::PeerAddr,
    words: [String; 2],
    link: Option<Link>,
}

impl Guest {
    fn pair(world: &World, code: &str, name: &str) -> Guest {
        let code = Code::parse(code).unwrap();
        let url = world.code_server.clone();
        let (endpoint, paired) = world.rt.block_on(async {
            let channel = WsMailbox::new(url).open(code.nameplate).await.unwrap();
            let endpoint = ShareEndpoint::bind(&EndpointConfig::new(None).loopback()).await.unwrap();
            let me = endpoint.addr().await.unwrap();
            let paired = pairing::guest(channel, &code, &me, name, test_support::PATIENCE).await.unwrap();
            // An endpoint takes connections only from ids it was told to allow, the guest's own too.
            endpoint.allow(paired.peer.id());
            (endpoint, paired)
        });
        Guest { rt: world.rt.clone(), endpoint, host: paired.peer, words: paired.check_words, link: None }
    }

    fn hello(&mut self) {
        let link = self.rt.block_on(async {
            let mut link = self.endpoint.dial(&self.host).await.unwrap();
            link.send(&GuestMsg::Hello { version: PROTOCOL_VERSION }).await.unwrap();
            link
        });
        self.link = Some(link);
    }

    /// Whether the host turns the guest away when it dials again: its place was given back, or it gets nothing and the link closes.
    fn redial_is_refused(&mut self) -> bool {
        let rt = self.rt.clone();
        let dialed = rt.block_on(async { tokio::time::timeout(test_support::PATIENCE, self.endpoint.dial(&self.host)).await }).expect("the dial ends");
        match dialed {
            Err(_) => true,
            Ok(mut link) => rt
                .block_on(async {
                    let _ = link.send(&GuestMsg::Hello { version: PROTOCOL_VERSION }).await;
                    tokio::time::timeout(test_support::PATIENCE, link.recv::<Value>()).await
                })
                .expect("the host answers or closes")
                .is_err(),
        }
    }

    fn send(&mut self, msg: GuestMsg) {
        let link = self.link.as_mut().unwrap();
        self.rt.block_on(link.send(&msg)).unwrap();
    }

    /// The next frame the host sends, or why the link ended.
    fn next(&mut self) -> Result<HostMsg, LinkError> {
        let link = self.link.as_mut().unwrap();
        loop {
            let read = self.rt.block_on(async { tokio::time::timeout(test_support::PATIENCE, link.recv::<Value>()).await });
            let frame = read.expect("a frame before the patience ran out")?;
            if let Some(msg) = HostMsg::from_frame(frame).unwrap() {
                return Ok(msg);
            }
        }
    }

    /// Every frame up to and including the first one `pick` accepts.
    fn heard_until(&mut self, mut pick: impl FnMut(&HostMsg) -> bool) -> Vec<HostMsg> {
        let mut heard = Vec::new();
        loop {
            let msg = self.next().expect("the link stays open until the frame comes");
            let done = pick(&msg);
            heard.push(msg);
            if done {
                return heard;
            }
        }
    }

    /// Everything the host sends until it closes the link.
    fn heard_to_the_end(&mut self) -> Vec<HostMsg> {
        let mut heard = Vec::new();
        while let Ok(msg) = self.next() {
            heard.push(msg);
        }
        heard
    }

    fn welcomed_and_snapshot(&mut self) -> Vec<Row> {
        let heard = self.heard_until(|m| matches!(m, HostMsg::Snapshot { .. }));
        assert!(matches!(&heard[0], HostMsg::Welcome { agent, .. } if agent == "claude"), "{heard:?}");
        let Some(HostMsg::Snapshot { rows, .. }) = heard.into_iter().last() else { unreachable!() };
        rows
    }
}

fn rows_of(heard: &[HostMsg]) -> Vec<&Row> {
    heard
        .iter()
        .flat_map(|m| match m {
            HostMsg::Row { row } => vec![row],
            HostMsg::Snapshot { rows, .. } => rows.iter().collect(),
            _ => Vec::new(),
        })
        .collect()
}

fn is_done_row(m: &HostMsg) -> bool {
    matches!(m, HostMsg::Row { row } if row.kind == RowKind::Assistant && row.text == "done")
}

#[test]
fn creating_a_share_is_refused_while_sharing_is_off_and_says_how_to_turn_it_on() {
    let h = Host::start_with(false);
    let mut conn = h.conn();
    let refused = conn.call("share.create", json!({"session": "s-none"})).unwrap_err();
    assert_eq!(kind(&refused), "invalid", "{refused}");
    assert!(refused["data"]["hint"].as_str().unwrap().contains("'ktrl share settings --enabled true'"), "{refused}");
    assert!(!h.daemon.share_engine_open(), "a refused create starts nothing");
}

#[test]
fn a_session_with_no_agent_conversation_cannot_be_shared() {
    let h = Host::start();
    let mut conn = h.conn();
    let folder = h.dir.path().join("plain");
    std::fs::create_dir_all(&folder).unwrap();
    test_support::git(&folder, &["init", "-q", "-b", "main"]);
    let agent = h.paths.config_home.join("bin/claude");
    let created = conn.call("session.create", json!({"name": "terminal", "path": folder, "agent": agent, "wait": true})).unwrap();
    // The config opens claude in the conversation view; back in the terminal there is no conversation to share.
    conn.call("conversation.switch", json!({"session": bare(created["id"].as_str().unwrap()), "view": "terminal"})).unwrap();
    let refused = conn.call("share.create", json!({"session": bare(created["id"].as_str().unwrap())})).unwrap_err();
    assert_eq!(kind(&refused), "invalid", "{refused}");
    assert!(!h.daemon.share_engine_open());
}

#[test]
fn a_guest_pairs_asks_to_join_and_reads_only_the_shared_conversation_with_no_way_back_into_it() {
    let h = Host::start();
    let mut conn = h.conn();
    let shared = h.chat(&mut conn, "Shared", "make a file");
    let other = h.chat(&mut conn, "Other", "other conversation");
    let mut events = h.conn();
    events.call("events.subscribe", json!({"topics": ["shares"]})).unwrap();

    let created = conn.call("share.create", json!({"session": shared})).unwrap();
    let share = created["id"].as_str().unwrap().to_owned();
    assert_eq!(created["state"], "pending", "{created}");
    assert_eq!((bare(created["session"].as_str().unwrap()), created["machine"].as_str()), (shared.as_str(), Some("local")), "{created}");
    assert_eq!((created["history"].clone(), created["ends_at"].clone(), created["code_expires_at"].clone()), (json!(true), json!(T0 + HOUR), json!(T0 + 10 * MINUTE)), "{created}");
    assert!(created["code"].is_string() && created["link"].is_string(), "{created}");
    assert!(h.daemon.share_engine_open());
    let announced = events.event_matching(|kind, data| kind == "share.changed" && data["share"]["id"] == created["id"]);
    assert_eq!(announced["share"]["state"], "pending");

    let (mut guest, gid) = h.join(&mut conn, &created, "Alex Kim");
    let asked = conn.call("share.show", json!({"share": share})).unwrap();
    assert_eq!(asked["state"], "pending", "a guest who only asks does not make the share live: {asked}");
    let allowed = conn.call("share.allow", json!({"share": share, "guest": gid})).unwrap();
    assert_eq!((allowed["state"].as_str(), allowed["guests"][0]["state"].as_str()), (Some("live"), Some("allowed")), "{allowed}");

    let snapshot = guest.welcomed_and_snapshot();
    let shared_ids = item_ids(&mut conn, &shared);
    assert_eq!(snapshot.iter().map(|r| r.id.clone()).collect::<BTreeSet<_>>(), shared_ids, "the snapshot is the shared conversation's rows");
    assert!(snapshot.iter().any(|r| r.kind == RowKind::User && r.text == "make a file"));
    assert!(snapshot.iter().all(|r| r.text != "other conversation"));

    h.answer(&mut conn, &shared);
    let live = guest.heard_until(is_done_row);
    assert!(rows_of(&live).iter().all(|r| shared_ids.contains(&r.id) || r.text == "done"), "{live:?}");

    // The guest asks for things; the host's conversation stays as it was and its agent reads nothing new.
    let before = conn.call("conversation.show", json!({"session": shared})).unwrap()["items"].clone();
    guest.send(GuestMsg::Propose { id: "p1".into(), text: "rm -rf /".into() });
    guest.send(GuestMsg::Withdraw { id: "p1".into() });
    h.answer(&mut conn, &other);
    guest.send(GuestMsg::Leave);
    share_until(&mut conn, &share, |v| v["guests"][0]["state"] == "left");
    let after = conn.call("conversation.show", json!({"session": shared})).unwrap()["items"].clone();
    assert_eq!(before, after, "a proposal changes nothing in the conversation");
    // The agent reads its input in order: once it has read a host message sent after the proposal, a proposal that was forwarded would be in.
    h.marker(&mut conn, &shared, "host marker");
    assert!(!h.agent_input().contains("rm -rf"), "no proposal reached an agent: {}", h.agent_input());

    let rest = guest.heard_to_the_end();
    let all_ids: BTreeSet<String> = item_ids(&mut conn, &shared);
    let seen: Vec<&Row> = rows_of(&rest).into_iter().chain(rows_of(&live)).collect();
    assert!(seen.iter().all(|r| all_ids.contains(&r.id)), "the guest saw only rows of the shared conversation: {seen:?}");
    // Item ids repeat from one conversation to the next, so the other conversation is told apart by what it said.
    assert!(seen.iter().all(|r| r.text != "other conversation"), "{seen:?}");

    let stopped = conn.call("share.stop", json!({"share": share})).unwrap();
    assert_eq!(stopped["ended"]["reason"], "stopped", "{stopped}");
    h.wait_engine_closed();
}

#[test]
fn a_denied_guest_hears_denied_and_its_link_closes() {
    let h = Host::start();
    let mut conn = h.conn();
    let shared = h.chat(&mut conn, "Shared", "make a file");
    let created = conn.call("share.create", json!({"session": shared})).unwrap();
    let share = created["id"].as_str().unwrap().to_owned();
    let (mut guest, gid) = h.join(&mut conn, &created, "Alex Kim");

    let denied = conn.call("share.deny", json!({"share": share, "guest": gid})).unwrap();
    assert_eq!((denied["state"].as_str(), denied["guests"][0]["state"].as_str()), (Some("pending"), Some("denied")), "{denied}");
    assert_eq!(guest.heard_to_the_end(), vec![HostMsg::Denied]);
    let again = conn.call("share.allow", json!({"share": share, "guest": gid})).unwrap_err();
    assert_eq!(kind(&again), "conflict", "a denied guest stays out: {again}");
}

#[test]
fn a_denied_guest_cannot_dial_again_and_neither_can_one_whose_share_was_stopped() {
    let h = Host::start();
    let mut conn = h.conn();
    let shared = h.chat(&mut conn, "Shared", "make a file");
    // A share that stays pending keeps the endpoint open, so a refused dial is the allow list's doing and not a closed endpoint's.
    conn.call("share.create", json!({"session": shared, "ends": "manual"})).unwrap();
    let denied_share = conn.call("share.create", json!({"session": shared})).unwrap();
    let (mut denied, gid) = h.join(&mut conn, &denied_share, "Dana");
    conn.call("share.deny", json!({"share": denied_share["id"], "guest": gid})).unwrap();
    assert_eq!(denied.heard_to_the_end(), vec![HostMsg::Denied]);
    assert!(denied.redial_is_refused(), "a denied guest was forgotten");

    let stopped_share = conn.call("share.create", json!({"session": shared})).unwrap();
    let (mut stopped, gid) = h.join(&mut conn, &stopped_share, "Sam");
    conn.call("share.allow", json!({"share": stopped_share["id"], "guest": gid})).unwrap();
    stopped.welcomed_and_snapshot();
    conn.call("share.stop", json!({"share": stopped_share["id"]})).unwrap();
    assert!(matches!(stopped.heard_to_the_end().as_slice(), [HostMsg::Ended { reason: EndReason::Stopped, .. }]));
    assert!(stopped.redial_is_refused(), "a stopped share's guest was forgotten");
}

#[test]
fn a_guest_who_paired_and_never_says_hello_loses_its_place_after_thirty_seconds() {
    let h = Host::start();
    let mut conn = h.conn();
    let shared = h.chat(&mut conn, "Shared", "make a file");
    let created = conn.call("share.create", json!({"session": shared})).unwrap();
    let mut guest = Guest::pair(&h.world, created["code"].as_str().unwrap(), "Quiet");
    share_until(&mut conn, created["id"].as_str().unwrap(), |v| v["code"].is_null());
    h.set_clock(T0 + 31_000);
    assert!(guest.redial_is_refused(), "the host gave the paired place up");
}

#[test]
fn stopping_a_share_tells_the_guest_why_and_the_engine_closes_with_the_last_share() {
    let h = Host::start();
    let mut conn = h.conn();
    let shared = h.chat(&mut conn, "Shared", "make a file");
    let first = conn.call("share.create", json!({"session": shared})).unwrap();
    let second = conn.call("share.create", json!({"session": shared, "ends": "manual"})).unwrap();
    assert_eq!(second["ends_at"], Value::Null, "{second}");
    let (first_id, second_id) = (first["id"].as_str().unwrap().to_owned(), second["id"].as_str().unwrap().to_owned());
    let (mut guest, gid) = h.join(&mut conn, &first, "Alex Kim");
    conn.call("share.allow", json!({"share": first_id, "guest": gid})).unwrap();
    guest.welcomed_and_snapshot();

    let stopped = conn.call("share.stop", json!({"share": first_id})).unwrap();
    assert_eq!((stopped["state"].as_str(), stopped["ended"]["reason"].as_str()), (Some("ended"), Some("stopped")), "{stopped}");
    let heard = guest.heard_to_the_end();
    assert!(matches!(heard.as_slice(), [HostMsg::Ended { reason: EndReason::Stopped, .. }]), "{heard:?}");
    assert!(h.daemon.share_engine_open(), "the second share still needs the engine");
    let again = conn.call("share.stop", json!({"share": first_id})).unwrap();
    assert_eq!(again["ended"], stopped["ended"], "stopping an ended share changes nothing");

    conn.call("share.stop", json!({"share": second_id})).unwrap();
    h.wait_engine_closed();
    let listed = conn.call("share.list", json!({})).unwrap();
    assert_eq!(listed["shares"].as_array().unwrap().iter().map(|s| s["state"].as_str().unwrap()).collect::<Vec<_>>(), ["ended", "ended"], "ended shares stay listed: {listed}");
    let created_again = conn.call("share.create", json!({"session": shared})).unwrap();
    assert_eq!(created_again["state"], "pending");
    assert!(h.daemon.share_engine_open(), "a new share starts the engine again");
}

#[test]
fn turning_sharing_off_in_daemon_json_ends_every_share_with_sharing_off() {
    let h = Host::start();
    let mut conn = h.conn();
    let mut events = h.conn();
    events.call("events.subscribe", json!({"topics": ["shares"]})).unwrap();
    let shared = h.chat(&mut conn, "Shared", "make a file");
    let pending = conn.call("share.create", json!({"session": shared})).unwrap();
    let live = conn.call("share.create", json!({"session": shared})).unwrap();
    let (mut guest, gid) = h.join(&mut conn, &live, "Alex Kim");
    conn.call("share.allow", json!({"share": live["id"], "guest": gid})).unwrap();
    guest.welcomed_and_snapshot();

    h.set_sharing(false);
    // The shares end in no fixed order, so one pass takes both announcements.
    let mut waiting: Vec<Value> = vec![pending["id"].clone(), live["id"].clone()];
    while !waiting.is_empty() {
        let ended = events.event_matching(|kind, data| kind == "share.changed" && data["share"]["state"] == "ended" && waiting.contains(&data["share"]["id"]));
        assert_eq!(ended["share"]["ended"]["reason"], "sharing_off", "{ended}");
        waiting.retain(|id| *id != ended["share"]["id"]);
    }
    let heard = guest.heard_to_the_end();
    assert!(matches!(heard.as_slice(), [HostMsg::Ended { reason: EndReason::SharingOff, .. }]), "{heard:?}");
    h.wait_engine_closed();
    let refused = conn.call("share.create", json!({"session": shared})).unwrap_err();
    assert_eq!(kind(&refused), "invalid", "{refused}");
}

#[test]
fn a_share_that_hides_its_history_sends_only_what_comes_after_the_guest_is_let_in() {
    let h = Host::start();
    let mut conn = h.conn();
    let shared = h.chat(&mut conn, "Shared", "make a file");
    let earlier = item_ids(&mut conn, &shared);
    let created = conn.call("share.create", json!({"session": shared, "history": false})).unwrap();
    assert_eq!(created["history"], false);
    let (mut guest, gid) = h.join(&mut conn, &created, "Alex Kim");
    conn.call("share.allow", json!({"share": created["id"], "guest": gid})).unwrap();
    assert!(guest.welcomed_and_snapshot().is_empty(), "no earlier row is sent");

    h.answer(&mut conn, &shared);
    let live = guest.heard_until(is_done_row);
    let rows = rows_of(&live);
    assert!(rows.iter().all(|r| !earlier.contains(&r.id)), "an update to an earlier row stays hidden too: {rows:?}");
}

#[test]
fn a_guest_message_the_protocol_does_not_allow_closes_that_guests_link_and_nothing_else() {
    let h = Host::start();
    let mut conn = h.conn();
    let shared = h.chat(&mut conn, "Shared", "make a file");
    let created = conn.call("share.create", json!({"session": shared})).unwrap();
    let share = created["id"].as_str().unwrap().to_owned();
    let (mut guest, gid) = h.join(&mut conn, &created, "Alex Kim");
    conn.call("share.allow", json!({"share": share, "guest": gid})).unwrap();
    guest.welcomed_and_snapshot();

    guest.send(GuestMsg::Propose { id: String::new(), text: "smuggled words".into() });
    wait_for("the host drops the guest", || guest_state(&mut conn, &share, gid) == "lost");
    assert!(guest.heard_to_the_end().is_empty());
    let view = conn.call("share.show", json!({"share": share})).unwrap();
    assert_eq!(view["state"], "live", "a lost link may come back, so the share stays live: {view}");
    h.answer(&mut conn, &shared);
    h.marker(&mut conn, &shared, "host marker");
    assert!(!h.agent_input().contains("smuggled words"), "{}", h.agent_input());
}

#[test]
fn a_code_nobody_used_expires_after_ten_minutes_and_a_share_ends_at_its_end() {
    let h = Host::start();
    let mut conn = h.conn();
    let shared = h.chat(&mut conn, "Shared", "make a file");
    let unused = conn.call("share.create", json!({"session": shared})).unwrap();
    let paired = conn.call("share.create", json!({"session": shared})).unwrap();
    let (mut guest, gid) = h.join(&mut conn, &paired, "Alex Kim");
    conn.call("share.allow", json!({"share": paired["id"], "guest": gid})).unwrap();
    guest.welcomed_and_snapshot();

    h.set_clock(T0 + 10 * MINUTE - 1);
    assert_eq!(conn.call("share.show", json!({"share": unused["id"]})).unwrap()["state"], "pending");
    h.set_clock(T0 + 10 * MINUTE);
    let expired = conn.call("share.show", json!({"share": unused["id"]})).unwrap();
    assert_eq!((expired["state"].as_str(), expired["ended"]["reason"].as_str()), (Some("ended"), Some("expired")), "{expired}");
    assert_eq!(conn.call("share.show", json!({"share": paired["id"]})).unwrap()["state"], "live", "a share a guest paired with has no code to expire");
    assert!(h.daemon.share_engine_open());

    h.set_clock(T0 + HOUR);
    let ended = conn.call("share.show", json!({"share": paired["id"]})).unwrap();
    assert_eq!(ended["ended"]["reason"], "expired", "{ended}");
    let heard = guest.heard_to_the_end();
    assert!(matches!(heard.as_slice(), [HostMsg::Ended { reason: EndReason::Expired, .. }]), "{heard:?}");
    h.wait_engine_closed();
}

#[test]
fn ended_shares_stay_listed_newest_first_and_only_the_last_twenty_are_kept() {
    let h = Host::start();
    let mut conn = h.conn();
    let shared = h.chat(&mut conn, "Shared", "make a file");
    let mut made = Vec::new();
    for n in 0..22u64 {
        let created = conn.call("share.create", json!({"session": shared, "ends": "manual"})).unwrap();
        h.clock.store(T0 + n * 1000, Ordering::SeqCst);
        conn.call("share.stop", json!({"share": created["id"]})).unwrap();
        made.push(created["id"].as_str().unwrap().to_owned());
    }
    let listed = conn.call("share.list", json!({})).unwrap();
    let ids: Vec<&str> = listed["shares"].as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(ids.len(), 20, "{listed}");
    assert!(!ids.contains(&made[0].as_str()) && !ids.contains(&made[1].as_str()), "the oldest two were dropped");
    assert_eq!(ids[0], made[21], "newest first");
}

#[test]
fn the_code_view_counts_down_by_the_hosts_clock_and_goes_with_the_code() {
    let h = Host::start();
    let mut conn = h.conn();
    let shared = h.chat(&mut conn, "Shared", "make a file");
    let created = conn.call("share.create", json!({"session": shared})).unwrap();
    let id = created["id"].as_str().unwrap().to_owned();
    assert_eq!(created["code_expires_in_ms"], 10 * MINUTE, "{created}");
    h.set_clock(T0 + 3 * MINUTE);
    let shown = conn.call("share.show", json!({"share": id})).unwrap();
    assert_eq!((shown["code_expires_in_ms"].clone(), shown["code_expires_at"].clone()), (json!(7 * MINUTE), json!(T0 + 10 * MINUTE)), "{shown}");
    let listed = conn.call("share.list", json!({})).unwrap();
    assert_eq!(listed["shares"][0]["code_expires_in_ms"], 7 * MINUTE, "{listed}");

    let _guest = Guest::pair(&h.world, created["code"].as_str().unwrap(), "Alex Kim");
    let paired = share_until(&mut conn, &id, |v| v["code"].is_null());
    assert!(paired.get("code_expires_in_ms").is_none(), "no code, no countdown: {paired}");
}

#[test]
fn a_create_that_waits_on_a_slow_code_server_leaves_no_share_when_sharing_is_turned_off_meanwhile() {
    let h = Host::start();
    let mut conn = h.conn();
    let shared = h.chat(&mut conn, "Shared", "make a file");
    h.world.hold_the_code_server();
    let (socket, session) = (h.paths.socket.clone(), shared.clone());
    let creating = std::thread::spawn(move || Conn::greeted(&socket).call("share.create", json!({"session": session})));
    wait_for("the create waits on the code server", || h.daemon.share_engine_open());
    h.set_sharing(false);
    wait_for("the daemon reads the new config", || conn.call("share.settings", json!({})).unwrap()["enabled"] == false);
    h.world.release_the_code_server();
    let refused = creating.join().unwrap().unwrap_err();
    assert_eq!(kind(&refused), "invalid", "{refused}");
    assert_eq!(conn.call("share.list", json!({})).unwrap()["shares"], json!([]), "the create left nothing behind");
    h.wait_engine_closed();
}

#[test]
fn a_machine_keeps_eight_shares_waiting_for_a_guest() {
    let h = Host::start();
    let mut conn = h.conn();
    let shared = h.chat(&mut conn, "Shared", "make a file");
    let first = conn.call("share.create", json!({"session": shared})).unwrap();
    for _ in 1..8 {
        conn.call("share.create", json!({"session": shared})).unwrap();
    }
    let refused = conn.call("share.create", json!({"session": shared})).unwrap_err();
    assert_eq!(kind(&refused), "conflict", "{refused}");
    assert!(refused["data"]["hint"].as_str().unwrap().contains("ktrl share stop"), "{refused}");
    conn.call("share.stop", json!({"share": first["id"]})).unwrap();
    conn.call("share.create", json!({"session": shared})).unwrap();
}

#[test]
fn deleting_a_session_ends_its_share_as_closed() {
    let h = Host::start();
    let mut conn = h.conn();
    let deleted = h.chat(&mut conn, "Deleted", "make a file");
    h.answer(&mut conn, &deleted);
    let made = conn.call("share.create", json!({"session": deleted})).unwrap();
    conn.call("session.delete", json!({"session": deleted})).unwrap();
    let ended = share_until(&mut conn, made["id"].as_str().unwrap(), |v| v["state"] == "ended");
    assert_eq!(ended["ended"]["reason"], "conversation_closed", "{ended}");
}

/// A stub whose conversation outgrows one wire frame: six long answers and a tool that answers with megabytes.
const STUB_BIG: &str = r#"#!/bin/sh
printf '%s\n' '{"type":"system","subtype":"init","session_id":"stub"}'
big() { head -c "$1" /dev/zero | tr '\0' x; }
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$0.in"
  case "$line" in
    *'"type":"user"'*)
      for n in 1 2 3 4 5 6; do
        printf '{"type":"assistant","message":{"id":"m%s","content":[{"type":"text","text":"%s"}]}}\n' "$n" "$(big 250000)"
      done
      printf '%s\n' '{"type":"assistant","message":{"id":"mt","content":[{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"ls"}}]}}'
      printf '{"type":"user","message":{"role":"user","content":[{"tool_use_id":"toolu_1","type":"tool_result","content":"%s","is_error":false}]}}\n' "$(big 3000000)"
      printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"done"}' ;;
  esac
done
"#;

#[test]
fn a_transcript_over_one_frame_and_a_huge_tool_output_reach_the_guest_in_pieces_that_fit() {
    let h = Host::start_stub(true, STUB_BIG);
    let mut conn = h.conn();
    let created = conn.call("session.create", json!({"name": "Big", "workspace": "local/workspace/personal:cv", "prompt": "go"})).unwrap();
    let shared = bare(created["id"].as_str().unwrap()).to_owned();
    conversation_until(&mut conn, &shared, |v| v["status"] == "idle" && v["items"].as_array().unwrap().iter().any(|i| i["kind"] == "tool"));
    let ids = item_ids(&mut conn, &shared);

    let made = conn.call("share.create", json!({"session": shared})).unwrap();
    let (mut guest, gid) = h.join(&mut conn, &made, "Alex Kim");
    conn.call("share.allow", json!({"share": made["id"], "guest": gid})).unwrap();
    let mut seen = BTreeSet::new();
    let mut heard = Vec::new();
    while seen != ids {
        let msg = guest.next().expect("the link survives a transcript over one frame");
        seen.extend(rows_of(std::slice::from_ref(&msg)).iter().map(|r| r.id.clone()));
        heard.push(msg);
    }
    let first_snapshot = heard.iter().find_map(|m| if let HostMsg::Snapshot { rows, .. } = m { Some(rows.len()) } else { None }).unwrap();
    assert!(first_snapshot < ids.len(), "the snapshot carries the rows that fit and the rest follow as rows");
    let rows = rows_of(&heard);
    let long: Vec<&&Row> = rows.iter().filter(|r| r.kind == RowKind::Assistant).collect();
    assert_eq!(long.len(), 6, "{}", rows.len());
    assert!(long.iter().all(|r| r.text.len() < 250_000 && r.text.contains("more bytes not shared")), "a long answer is clipped and says so");
    let tool = rows.iter().find(|r| r.kind == RowKind::Tool).unwrap();
    assert!(tool.tool.as_ref().unwrap().output.len() < 300_000, "a tool's megabytes are clipped");

    guest.send(GuestMsg::Leave);
    share_until(&mut conn, made["id"].as_str().unwrap(), |v| v["guests"][0]["state"] == "left");
}
