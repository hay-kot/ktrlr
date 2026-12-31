//! The ssh link against an in-process russh server (tests/support/ssh_server.rs) that serves `ktrl daemon stdio` from a scripted
//! daemon. Each test waits on what the listener hears or the server counts, never on a sleep.

mod support;
use support::heard::{Listened, listener};
use support::scripted_daemon::ScriptedDaemon;
use support::ssh_server::{self, Exec, ExecResult, Running, Spec};

use ktrlr_mobile::hub::{Hub, HubOptions, LinkState};
use ktrlr_mobile::signer::{KeySigner, SoftwareSigner, authorized_keys_line};
use ktrlr_mobile::ssh::{ConnectOutcome, ConnectStep, REMOTE_DAEMON_COMMAND, SshLinks, SshTarget};
use ktrlr_mobile::transport::LinkFactory;
use russh::kex;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::net::{TcpListener, TcpSocket, TcpStream};

/// Answers every exec with an exit status, as a shell does when the program is missing.
struct NoKtrl;

impl Exec for NoKtrl {
    fn exec(&self, _command: &str) -> ExecResult {
        ExecResult::Exit { code: 127, stderr: "ktrl is not installed on this machine\n".into() }
    }
}

const HOST_SEED: u8 = 7;

struct Rig {
    server: Running,
    signer: Arc<SoftwareSigner>,
}

/// A server's settings and the device key they do, or do not, authorize.
fn spec(kex: Option<Vec<kex::Name>>, exec: Arc<dyn Exec>, authorize_device: bool) -> (Spec, Arc<SoftwareSigner>) {
    let (signer, _) = SoftwareSigner::generate();
    let signer = Arc::new(signer);
    let device_key = ktrlr_mobile::signer::public_key(signer.as_ref(), "").unwrap();
    let other_key = ktrlr_mobile::signer::public_key(&SoftwareSigner::generate().0, "").unwrap();
    let authorized = vec![if authorize_device { device_key } else { other_key }];
    (Spec { host_key: ssh_server::host_key(HOST_SEED), authorized, authorized_file: None, kex, exec }, signer)
}

async fn rig_with(kex: Option<Vec<kex::Name>>, exec: Arc<dyn Exec>, authorize_device: bool) -> Rig {
    let (spec, signer) = spec(kex, exec, authorize_device);
    Rig { server: ssh_server::start(spec, "127.0.0.1:0").await, signer }
}

async fn rig() -> Rig {
    rig_with(None, Arc::new(ScriptedDaemon), true).await
}

impl Rig {
    fn target(&self, pinned: Option<String>) -> SshTarget {
        SshTarget { host: "127.0.0.1".into(), port: self.server.addr.port(), user: "can".into(), pinned, key_comment: "ktrlr-ios test".into() }
    }

    fn links(&self, pinned: Option<String>) -> Arc<SshLinks> {
        Arc::new(SshLinks::new(self.target(pinned), self.signer.clone() as Arc<dyn KeySigner>))
    }

    fn pinned(&self) -> Option<String> {
        Some(ssh_server::openssh(&ssh_server::host_key(HOST_SEED)))
    }
}

fn hub(links: Arc<SshLinks>) -> (Arc<Hub>, Listened) {
    let (listener, heard) = listener();
    let options = HubOptions { backoff_initial: Duration::ZERO, backoff_max: Duration::ZERO, ..HubOptions::default() };
    (Hub::over_ssh_with(links, listener, None, options), heard)
}

/// A port that refuses every dial and that no test beside this one can be given. A port only found free and let go can be
/// handed to such a test, which then answers the dial. The socket that keeps it is connected to `_peer`, because macOS leaves
/// a dial to a port that is bound and nothing more without an answer.
struct ClosedPort {
    port: u16,
    _held: TcpStream,
    _peer: TcpListener,
}

impl ClosedPort {
    async fn new() -> ClosedPort {
        let peer = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let socket = ClosedPort::socket(0);
        let port = socket.local_addr().unwrap().port();
        ClosedPort { port, _held: socket.connect(peer.local_addr().unwrap()).await.unwrap(), _peer: peer }
    }

    /// Opens the port without letting go of it first.
    fn listen(&self) -> TcpListener {
        ClosedPort::socket(self.port).listen(16).unwrap()
    }

    fn socket(port: u16) -> TcpSocket {
        let socket = TcpSocket::new_v4().unwrap();
        socket.set_reuseport(true).unwrap();
        socket.bind(([127, 0, 0, 1], port).into()).unwrap();
        socket
    }
}

#[tokio::test]
async fn first_contact_returns_the_fingerprint_and_sends_no_credentials() {
    let rig = rig().await;
    let (hub, _heard) = hub(rig.links(None));
    let outcome = hub.connect().await;
    let ConnectOutcome::HostKeyUnknown { host_key, kex, post_quantum } = outcome else { panic!("{outcome:?}") };
    let expected = ssh_server::host_key(HOST_SEED);
    assert_eq!(host_key.sha256, ssh_server::fingerprint(&expected));
    assert_eq!(host_key.openssh, ssh_server::openssh(&expected));
    assert_eq!(host_key.algorithm, "ssh-ed25519");
    assert_eq!((kex.as_str(), post_quantum), ("mlkem768x25519-sha256", true));
    assert!(rig.server.stats.auth.lock().unwrap().is_empty(), "nothing is sent before the person trusts the key");
    assert!(rig.server.stats.commands.lock().unwrap().is_empty());
}

#[tokio::test]
async fn pinning_the_offered_key_connects_and_the_hub_loads_its_snapshot() {
    let rig = rig().await;
    let (hub, mut heard) = hub(rig.links(None));
    let ConnectOutcome::HostKeyUnknown { host_key, .. } = hub.connect().await else { panic!("expected first contact") };
    hub.pin_host_key(host_key.openssh.clone());

    let outcome = hub.connect().await;
    let ConnectOutcome::Connected { kex, post_quantum, host_key: connected_key } = outcome else { panic!("{outcome:?}") };
    assert_eq!((kex.as_str(), post_quantum, &connected_key), ("mlkem768x25519-sha256", true, &host_key));

    let snapshot = heard.snapshot(|_| true).await;
    assert_eq!(snapshot.sessions[0].name, "api work");
    let link = heard.link(|l| matches!(l, LinkState::Connected { .. })).await;
    assert_eq!(link, LinkState::Connected { kex: "mlkem768x25519-sha256".into(), post_quantum: true });
    assert_eq!(*rig.server.stats.auth.lock().unwrap(), ["none", "publickey"], "none first, then the key");
    hub.disconnect().await;
}

#[tokio::test]
async fn a_changed_host_key_is_refused_before_any_credentials_are_sent() {
    let rig = rig().await;
    let stale = ssh_server::openssh(&ssh_server::host_key(HOST_SEED + 1));
    let (hub, _heard) = hub(rig.links(Some(stale.clone())));
    let outcome = hub.connect().await;
    let ConnectOutcome::HostKeyChanged { pinned, offered } = outcome else { panic!("{outcome:?}") };
    assert_eq!(pinned, stale);
    assert_eq!(offered.sha256, ssh_server::fingerprint(&ssh_server::host_key(HOST_SEED)));
    assert!(rig.server.stats.auth.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_key_the_hub_does_not_know_is_refused_with_the_line_to_copy() {
    let rig = rig_with(None, Arc::new(ScriptedDaemon), false).await;
    let (hub, _heard) = hub(rig.links(rig.pinned()));
    let outcome = hub.connect().await;
    let ConnectOutcome::KeyRefused { public_key_line } = outcome else { panic!("{outcome:?}") };
    assert_eq!(public_key_line, authorized_keys_line(rig.signer.as_ref(), "ktrlr-ios test").unwrap());
    assert_eq!(*rig.server.stats.auth.lock().unwrap(), ["none", "publickey"]);
    assert!(rig.server.stats.commands.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_hybrid_kex_is_used_when_the_hub_offers_it_and_the_next_best_when_it_does_not() {
    let cases: [(&str, Vec<kex::Name>, &str, bool); 3] = [
        ("mlkem", vec![kex::MLKEM768X25519_SHA256, kex::CURVE25519], "mlkem768x25519-sha256", true),
        ("sntrup", vec![kex::SNTRUP761X25519_SHA512_OPENSSH, kex::CURVE25519], "sntrup761x25519-sha512@openssh.com", true),
        ("curve25519", vec![kex::CURVE25519, kex::EXTENSION_SUPPORT_AS_SERVER], "curve25519-sha256", false),
    ];
    for (label, offered, negotiated, post_quantum) in cases {
        let rig = rig_with(Some(offered), Arc::new(ScriptedDaemon), true).await;
        let (hub, _heard) = hub(rig.links(rig.pinned()));
        let outcome = hub.connect().await;
        let ConnectOutcome::Connected { kex, post_quantum: pq, .. } = outcome else { panic!("{label}: {outcome:?}") };
        assert_eq!((kex.as_str(), pq), (negotiated, post_quantum), "{label}");
        hub.disconnect().await;
    }
}

#[tokio::test]
async fn a_dropped_channel_reconnects_on_the_same_ssh_session() {
    let rig = rig().await;
    let (hub, mut heard) = hub(rig.links(rig.pinned()));
    assert!(matches!(hub.connect().await, ConnectOutcome::Connected { .. }));
    heard.snapshot(|_| true).await;
    heard.link(|l| matches!(l, LinkState::Connected { .. })).await;

    rig.server.drop_exec_channels().await;
    heard.link(|l| matches!(l, LinkState::Reconnecting | LinkState::Offline { .. })).await;
    heard.link(|l| matches!(l, LinkState::Connected { .. })).await;
    assert_eq!(rig.server.stats.commands.lock().unwrap().len(), 5, "a preflight channel, calls and events, then calls and events again");
    assert_eq!(rig.server.stats.sessions.load(Ordering::SeqCst), 1, "the channels came back on the one ssh connection");
    hub.disconnect().await;
}

/// A hub whose daemon can be taken away: while it is down, `ktrl daemon stdio` ends at once, as it does while ktrlr replaces the
/// daemon on an update.
struct RestartingDaemon {
    up: AtomicBool,
}

impl Exec for RestartingDaemon {
    fn exec(&self, command: &str) -> ExecResult {
        if self.up.load(Ordering::SeqCst) { ScriptedDaemon.exec(command) } else { ExecResult::Exit { code: 1, stderr: "ktrl: the daemon is not running\n".into() } }
    }
}

#[tokio::test]
async fn a_daemon_that_restarts_is_followed_again_on_the_same_ssh_session() {
    let daemon = Arc::new(RestartingDaemon { up: AtomicBool::new(true) });
    let rig = rig_with(None, daemon.clone(), true).await;
    let (hub, mut heard) = hub(rig.links(rig.pinned()));
    assert!(matches!(hub.connect_and_retry().await, ConnectOutcome::Connected { .. }));
    heard.link(|l| matches!(l, LinkState::Connected { .. })).await;

    // The daemon goes away: its connections end, and every new one finds nothing to talk to.
    daemon.up.store(false, Ordering::SeqCst);
    rig.server.drop_exec_channels().await;
    match heard.link(|l| matches!(l, LinkState::Offline { reason } if reason.contains("hello"))).await {
        LinkState::Offline { reason } => assert!(reason.contains("did not say hello"), "{reason}"),
        other => panic!("{other:?}"),
    }
    assert!(hub.refresh().await.is_err(), "nothing is sent while the daemon is away");

    // The new daemon is up: the hub finds it without a connect call, a new handshake or a new key signature.
    daemon.up.store(true, Ordering::SeqCst);
    heard.link(|l| matches!(l, LinkState::Connected { .. })).await;
    assert_eq!(hub.snapshot().sessions.len(), 1);
    assert_eq!(rig.server.stats.sessions.load(Ordering::SeqCst), 1, "the ssh connection outlived the daemon");
    assert_eq!(rig.server.stats.auth.lock().unwrap().iter().filter(|method| method.as_str() == "publickey").count(), 1, "the device key signed once");
    hub.disconnect().await;
}

#[tokio::test]
async fn a_link_that_stopped_answering_comes_back_on_a_new_ssh_session() {
    let rig = rig().await;
    let links = rig.links(rig.pinned());
    let (hub, mut heard) = hub(links.clone());
    assert!(matches!(hub.connect().await, ConnectOutcome::Connected { .. }));
    heard.link(|l| matches!(l, LinkState::Connected { .. })).await;

    // What the hub calls when a probe or the heartbeat times out.
    LinkFactory::unresponsive(links.as_ref()).await;
    heard.link(|l| matches!(l, LinkState::Reconnecting | LinkState::Offline { .. })).await;
    heard.link(|l| matches!(l, LinkState::Connected { .. })).await;
    assert_eq!(rig.server.stats.sessions.load(Ordering::SeqCst), 2, "the reconnect dialled again instead of asking the old connection for a channel");
    hub.disconnect().await;
}

#[tokio::test]
async fn a_hub_without_ktrl_is_incompatible_and_says_so() {
    let rig = rig_with(None, Arc::new(NoKtrl), true).await;
    let (hub, _heard) = hub(rig.links(rig.pinned()));
    let outcome = hub.connect().await;
    let ConnectOutcome::Incompatible { message } = outcome else { panic!("{outcome:?}") };
    assert!(message.contains("ktrl is not installed"), "{message}");
}

#[tokio::test]
async fn a_closed_port_is_unreachable_at_the_tcp_step() {
    let rig = rig().await;
    let closed = ClosedPort::new().await;
    let mut target = rig.target(rig.pinned());
    target.port = closed.port;
    let links = Arc::new(SshLinks::new(target, rig.signer.clone() as Arc<dyn KeySigner>));
    let (hub, _heard) = hub(links);
    let outcome = hub.connect().await;
    assert!(matches!(outcome, ConnectOutcome::Unreachable { step: ConnectStep::Tcp, .. }), "{outcome:?}");
}

#[tokio::test]
async fn a_trusted_hub_that_cannot_be_reached_is_tried_again_until_it_answers() {
    let (spec, signer) = spec(None, Arc::new(ScriptedDaemon), true);
    let closed = ClosedPort::new().await;
    let pinned = Some(ssh_server::openssh(&ssh_server::host_key(HOST_SEED)));
    let target = SshTarget { host: "127.0.0.1".into(), port: closed.port, user: "can".into(), pinned, key_comment: "ktrlr-ios test".into() };
    let (hub, mut heard) = hub(Arc::new(SshLinks::new(target, signer as Arc<dyn KeySigner>)));

    let outcome = hub.connect_and_retry().await;
    assert!(matches!(outcome, ConnectOutcome::Unreachable { step: ConnectStep::Tcp, .. }), "{outcome:?}");
    heard.link(|l| matches!(l, LinkState::Offline { .. })).await;

    // The hub wakes up: nothing calls connect again.
    let _server = ssh_server::serve(spec, closed.listen());
    heard.link(|l| matches!(l, LinkState::Connected { .. })).await;
    assert_eq!(hub.snapshot().sessions.len(), 1);
    hub.disconnect().await;
}

#[tokio::test]
async fn a_hub_that_is_not_trusted_yet_or_was_asked_once_is_not_tried_again() {
    let closed = ClosedPort::new().await;
    let (_, signer) = spec(None, Arc::new(ScriptedDaemon), true);
    let target = |pinned| SshTarget { host: "127.0.0.1".into(), port: closed.port, user: "can".into(), pinned, key_comment: "ktrlr-ios test".into() };
    let pin = Some(ssh_server::openssh(&ssh_server::host_key(HOST_SEED)));

    // The form's probe: one attempt, whatever it holds.
    let (once, mut heard_once) = hub(Arc::new(SshLinks::new(target(pin), signer.clone() as Arc<dyn KeySigner>)));
    assert!(matches!(once.connect().await, ConnectOutcome::Unreachable { .. }));
    // No pin: the next attempt could only ask the person to trust a key.
    let (unpinned, mut heard_unpinned) = hub(Arc::new(SshLinks::new(target(None), signer as Arc<dyn KeySigner>)));
    assert!(matches!(unpinned.connect_and_retry().await, ConnectOutcome::Unreachable { .. }));

    // A stop is the next thing each listener hears: a hub that tried again would have said so first.
    for (hub, heard) in [(once, &mut heard_once), (unpinned, &mut heard_unpinned)] {
        hub.stop().await;
        assert_eq!(heard.link(|_| true).await, LinkState::Offline { reason: "stopped".into() });
    }
}

/// Runs the command as sshd does on a hub, with a stub ktrl in one place at a time.
#[test]
fn the_remote_command_runs_ktrl_from_each_place_the_desktop_puts_it() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    let run = || {
        let out = std::process::Command::new("sh")
            .args(["-c", REMOTE_DAEMON_COMMAND])
            .env("HOME", home)
            .env("PATH", format!("{}:/usr/bin:/bin", home.join("on-path").display()))
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        (out.status.code(), String::from_utf8_lossy(&out.stdout).trim().to_owned(), String::from_utf8_lossy(&out.stderr).trim().to_owned())
    };
    // Last choice first: each place wins over the ones before it.
    for place in ["on-path/ktrl", ".local/bin/ktrl", ".local/share/ktrlr/bin/ktrl-0.1.2", ".local/share/ktrlr/bin/ktrl"] {
        let ktrl = home.join(place);
        std::fs::create_dir_all(ktrl.parent().unwrap()).unwrap();
        std::fs::write(&ktrl, format!("#!/bin/sh\necho \"{place} $*\"\n")).unwrap();
        std::fs::set_permissions(&ktrl, PermissionsExt::from_mode(0o755)).unwrap();
        assert_eq!(run(), (Some(0), format!("{place} daemon stdio"), String::new()));
    }
    std::fs::remove_dir_all(home).unwrap();
    assert_eq!(run(), (Some(127), String::new(), "ktrl is not installed on this machine".into()));
    assert!(REMOTE_DAEMON_COMMAND.starts_with("sh -c '"), "a login shell that is not POSIX still runs it");
}
