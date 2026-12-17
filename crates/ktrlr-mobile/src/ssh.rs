//! The ssh link to the hub, on russh: key exchange with a post-quantum hybrid first, the host key checked against a pinned one,
//! public-key auth through a [`KeySigner`], and each daemon connection as an exec channel of `ktrl daemon stdio` on that one session.
//!
//! Trust is two steps (plan, "Two-step host-key trust"): with no pinned key, `connect` finishes the handshake, sends no
//! credentials, and answers `HostKeyUnknown` with the key's fingerprint. The caller pins the key and connects again.

use crate::hub::{Hub, HubListener, HubOptions};
use crate::route::{NetworkKind, Route, RouteRule, choose_route, dial_in_order};
use crate::rpc::RpcClient;
use crate::signer::{KeySigner, KeySignerAuth, public_key};
use crate::transport::{BoxWrite, CoreStream, CoreStreams, Link, LinkFactory, Transport};
use russh::client::{self, Handle, Handler, Msg};
use russh::keys::PublicKeyOrCertificate;
use russh::keys::ssh_key::{Algorithm, HashAlg, PublicKey};
use russh::{ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Disconnect, Preferred, kex};
use std::borrow::Cow;
use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::time::timeout;

/// Key exchange, most preferred first: ML-KEM hybrid (OpenSSH 9.9+), then sntrup761 hybrid (OpenSSH 8.5+), then curve25519.
/// The two trailing names are the markers that switch on strict kex and server-sig-algs.
const KEX_ORDER: &[kex::Name] = &[
    kex::MLKEM768X25519_SHA256,
    kex::SNTRUP761X25519_SHA512,
    kex::SNTRUP761X25519_SHA512_OPENSSH,
    kex::CURVE25519,
    kex::CURVE25519_PRE_RFC_8731,
    kex::EXTENSION_SUPPORT_AS_CLIENT,
    kex::EXTENSION_OPENSSH_STRICT_KEX_AS_CLIENT,
];

/// Sets `k` to the hub's ktrl, or to nothing when there is none.
macro_rules! find_ktrl {
    () => {
        r#"k="$HOME/.local/share/ktrlr/bin/ktrl"; [ -x "$k" ] || k=$(ls -1t "$HOME"/.local/share/ktrlr/bin/ktrl-* 2>/dev/null | head -n 1); [ -x "$k" ] || k="$HOME/.local/bin/ktrl"; [ -x "$k" ] || k=$(command -v ktrl); "#
    };
}

macro_rules! remote_ktrl {
    ($($subcommand:literal)+) => {
        concat!(
            "sh -c '",
            find_ktrl!(),
            r#"[ -x "$k" ] || { echo "ktrl is not installed on this machine" >&2; exit 127; }; exec "$k" "#,
            $($subcommand,)+ "'"
        )
    };
}

/// The command of each RPC channel (`ktrl daemon stdio`). sshd hands it to the login shell, which may not be POSIX (fish), so `sh` runs the script. It finds
/// `ktrl` where the desktop puts it (`~/.local/share/ktrlr/bin`, unversioned or the newest `ktrl-<version>`), then the link in
/// `~/.local/bin`, then PATH, and exits 127 when there is none.
pub const REMOTE_DAEMON_COMMAND: &str = remote_ktrl!("daemon stdio");
/// The terminal channel's command: `ktrl core stdio`, found the same way. A ktrl released before that subcommand existed fails the
/// `--help` probe, and the script runs the pinned `hc connect` in the app's core session instead. `ktrl core stdio` only execs
/// the same `hc connect`, so the bytes on the channel are the same either way. The `hc` path and session default are the
/// ones `ktrl core stdio` uses (`KTRLR_HC`, `KTRLR_HC_SESSION`, else `ktrlr`).
pub const REMOTE_CORE_COMMAND: &str = concat!(
    "sh -c '",
    find_ktrl!(),
    r#"h="${KTRLR_HC:-$HOME/.local/share/ktrlr/bin/hc}"; if [ -x "$k" ] && "$k" core stdio --help >/dev/null 2>&1; then exec "$k" core stdio; fi; [ -x "$h" ] || { echo "neither ktrl core stdio nor the pinned hc is available on this machine; start the ktrlr app there once" >&2; exit 127; }; HC_SESSION="${KTRLR_HC_SESSION:-ktrlr}"; export HC_SESSION; exec "$h" connect'"#
);

const RESOLVE_TIMEOUT: Duration = Duration::from_secs(10);
const TCP_TIMEOUT: Duration = Duration::from_secs(10);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const AUTH_TIMEOUT: Duration = Duration::from_secs(60);
const EXEC_TIMEOUT: Duration = Duration::from_secs(10);
const HELLO_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a failed exec waits for the exit status that explains it.
const EXIT_STATUS_WAIT: Duration = Duration::from_secs(2);
const KEEPALIVE: Duration = Duration::from_secs(15);
/// How long one of several routes gets to answer before the next is tried.
const DIAL_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, uniffi::Record)]
pub struct DeviceConfig {
    /// The device's addresses in the person's order, with the rule that says when each is used. One host key is pinned for all of them.
    pub routes: Vec<Route>,
    /// The login on every route that names none of its own.
    pub user: String,
    pub name: String,
    /// OpenSSH `type base64` of the pinned host key; None on first use.
    pub pinned_host_key: Option<String>,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct HostKey {
    pub algorithm: String,
    /// `type base64`, the form `DeviceConfig.pinned_host_key` takes.
    pub openssh: String,
    /// `SHA256:...`, as ssh prints it.
    pub sha256: String,
}

#[derive(Clone, Copy, Debug, PartialEq, uniffi::Enum)]
pub enum ConnectStep {
    Resolve,
    Tcp,
    Handshake,
    Auth,
    Exec,
    Hello,
    /// No address of the device fits the network the phone is on, so nothing was dialled.
    Route,
}

#[derive(Clone, Debug, PartialEq, uniffi::Enum)]
pub enum ConnectOutcome {
    Connected {
        kex: String,
        post_quantum: bool,
        host_key: HostKey,
    },
    /// First use: the caller shows the trust sheet, pins `host_key.openssh` and connects again. No credentials were sent.
    HostKeyUnknown {
        host_key: HostKey,
        kex: String,
        post_quantum: bool,
    },
    /// Hard stop: no trust button.
    HostKeyChanged {
        pinned: String,
        offered: HostKey,
    },
    /// The hub does not know this device's key: show `public_key_line` to copy.
    KeyRefused {
        public_key_line: String,
    },
    /// The hub answers but has no usable `ktrl`: it is not installed, or its daemon refuses this app's protocol.
    Incompatible {
        message: String,
    },
    /// Which step failed, for the hub-unreachable screen.
    Unreachable {
        step: ConnectStep,
        message: String,
    },
}

impl ConnectOutcome {
    /// A sentence for logs and for the error of a link that cannot open.
    pub fn describe(&self) -> String {
        match self {
            ConnectOutcome::Connected { .. } => "connected".into(),
            ConnectOutcome::HostKeyUnknown { host_key, .. } => format!("the hub's host key is not trusted yet ({})", host_key.sha256),
            ConnectOutcome::HostKeyChanged { offered, .. } => format!("the hub's host key changed (now {})", offered.sha256),
            ConnectOutcome::KeyRefused { .. } => "the hub refused this device's key".into(),
            ConnectOutcome::Incompatible { message } => message.clone(),
            ConnectOutcome::Unreachable { step, message } => format!("{step:?}: {message}"),
        }
    }
}

fn unreachable(step: ConnectStep, message: impl ToString) -> ConnectOutcome {
    ConnectOutcome::Unreachable { step, message: message.to_string() }
}

pub fn is_post_quantum(kex: &str) -> bool {
    kex.starts_with("mlkem") || kex.starts_with("sntrup")
}

fn host_key_of(key: &PublicKey) -> HostKey {
    let mut bare = key.clone();
    bare.set_comment("");
    HostKey { algorithm: key.algorithm().to_string(), openssh: bare.to_openssh().map(|line| line.trim().to_owned()).unwrap_or_default(), sha256: key.fingerprint(HashAlg::Sha256).to_string() }
}

#[derive(Clone, Debug)]
pub struct SshTarget {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// The pinned host key, or None before the first trust.
    pub pinned: Option<String>,
    /// Goes in the authorized_keys line the person copies.
    pub key_comment: String,
}

#[derive(Default)]
struct Seen {
    host_key: Option<PublicKey>,
    kex: Option<String>,
    mismatch: bool,
}

struct Checker {
    pinned: Option<PublicKey>,
    seen: Arc<Mutex<Seen>>,
}

impl Handler for Checker {
    type Error = russh::Error;

    async fn check_server_key(&mut self, server_public_key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = server_public_key else { return Ok(false) };
        let mut seen = self.seen.lock().unwrap();
        seen.host_key = Some(key.clone());
        // Without a pin the handshake finishes so the caller can show the fingerprint; nothing secret has been sent yet.
        let trusted = self.pinned.as_ref().is_none_or(|pinned| pinned.key_data() == key.key_data());
        seen.mismatch = !trusted;
        Ok(trusted)
    }

    async fn kex_done(&mut self, _shared_secret: Option<&[u8]>, names: &russh::Names, _session: &mut client::Session) -> Result<(), Self::Error> {
        self.seen.lock().unwrap().kex = Some(names.kex.as_ref().to_owned());
        Ok(())
    }
}

fn client_config(pinned: Option<&PublicKey>) -> client::Config {
    let mut preferred = Preferred::default();
    preferred.kex = Cow::Borrowed(KEX_ORDER);
    if let Some(pinned) = pinned {
        // Offering the pinned key's type first makes a server that holds several keys present the one we pinned.
        let first: Algorithm = pinned.algorithm();
        let mut keys = vec![first.clone()];
        keys.extend(preferred.key.iter().filter(|a| **a != first).cloned());
        preferred.key = Cow::Owned(keys);
    }
    client::Config { preferred, keepalive_interval: Some(KEEPALIVE), keepalive_max: 3, nodelay: true, ..client::Config::default() }
}

/// What the finished handshake negotiated.
#[derive(Clone, Debug, PartialEq)]
pub struct Negotiated {
    pub kex: String,
    pub post_quantum: bool,
    pub host_key: HostKey,
}

/// An authenticated ssh connection. Each [`SshSession::open_exec`] is a channel on it.
pub struct SshSession {
    handle: Handle<Checker>,
    pub negotiated: Negotiated,
}

impl SshSession {
    /// Resolves, connects, completes the handshake, checks the host key and authenticates. Every way this can fail is a
    /// non-`Connected` [`ConnectOutcome`]; the `ktrl` check comes after, in [`preflight`].
    pub async fn connect(target: &SshTarget, signer: Arc<dyn KeySigner>) -> Result<SshSession, ConnectOutcome> {
        SshSession::connect_within(target, signer, None).await
    }

    /// As [`SshSession::connect`], with `limit` capping the steps that wait on the network (lookup, TCP, handshake). Auth is not capped:
    /// it may wait for the person.
    pub async fn connect_within(target: &SshTarget, signer: Arc<dyn KeySigner>, limit: Option<Duration>) -> Result<SshSession, ConnectOutcome> {
        let cap = |step: Duration| limit.map_or(step, |limit| limit.min(step));
        let pinned = match &target.pinned {
            Some(line) => Some(PublicKey::from_openssh(line).map_err(|e| unreachable(ConnectStep::Handshake, format!("the pinned host key is unreadable: {e}")))?),
            None => None,
        };
        let key = public_key(signer.as_ref(), &target.key_comment).map_err(|e| unreachable(ConnectStep::Auth, e))?;

        let addrs: Vec<_> = timeout(cap(RESOLVE_TIMEOUT), tokio::net::lookup_host((target.host.as_str(), target.port)))
            .await
            .map_err(|_| unreachable(ConnectStep::Resolve, format!("looking up {} took too long", target.host)))?
            .map_err(|e| unreachable(ConnectStep::Resolve, format!("cannot look up {}: {e}", target.host)))?
            .collect();
        if addrs.is_empty() {
            return Err(unreachable(ConnectStep::Resolve, format!("{} has no address", target.host)));
        }
        let stream = timeout(cap(TCP_TIMEOUT), tcp(&addrs))
            .await
            .map_err(|_| unreachable(ConnectStep::Tcp, format!("{}:{} did not answer", target.host, target.port)))?
            .map_err(|e| unreachable(ConnectStep::Tcp, e))?;

        let seen = Arc::new(Mutex::new(Seen::default()));
        let checker = Checker { pinned: pinned.clone(), seen: seen.clone() };
        let handshake = timeout(cap(HANDSHAKE_TIMEOUT), client::connect_stream(Arc::new(client_config(pinned.as_ref())), stream, checker)).await;
        let (offered, kex) = {
            let seen = seen.lock().unwrap();
            (seen.host_key.clone(), seen.kex.clone())
        };
        let mut handle = match handshake {
            Err(_) => return Err(unreachable(ConnectStep::Handshake, "the hub did not finish the handshake in time")),
            Ok(Err(error)) => {
                let changed = seen.lock().unwrap().mismatch;
                return Err(match (changed, pinned, offered) {
                    (true, Some(pinned), Some(offered)) => ConnectOutcome::HostKeyChanged { pinned: host_key_of(&pinned).openssh, offered: host_key_of(&offered) },
                    _ => unreachable(ConnectStep::Handshake, error),
                });
            }
            Ok(Ok(handle)) => handle,
        };
        let (Some(offered), Some(kex)) = (offered, kex) else { return Err(unreachable(ConnectStep::Handshake, "the handshake ended without a host key")) };
        let negotiated = Negotiated { post_quantum: is_post_quantum(&kex), kex, host_key: host_key_of(&offered) };

        if pinned.is_none() {
            let _ = handle.disconnect(Disconnect::ByApplication, "host key not trusted yet", "en").await;
            return Err(ConnectOutcome::HostKeyUnknown { host_key: negotiated.host_key, kex: negotiated.kex, post_quantum: negotiated.post_quantum });
        }

        let public_key_line = key.to_openssh().map_err(|e| unreachable(ConnectStep::Auth, e))?;
        let user = target.user.clone();
        let authenticate = async {
            // The plan's order: "none" first, which also names the user to the server, then the key.
            if handle.authenticate_none(user.clone()).await?.success() {
                return Ok::<_, russh::Error>(Ok(true));
            }
            match handle.authenticate_publickey_with(user, key, None, &mut KeySignerAuth(signer)).await {
                Ok(result) => Ok(Ok(result.success())),
                Err(crate::signer::AuthError::Sign(e)) => Ok(Err(e)),
                Err(crate::signer::AuthError::Send(_)) => Err(russh::Error::SendError),
            }
        };
        match timeout(AUTH_TIMEOUT, authenticate).await {
            Err(_) => return Err(unreachable(ConnectStep::Auth, "authentication took too long")),
            Ok(Err(e)) => return Err(unreachable(ConnectStep::Auth, e)),
            Ok(Ok(Err(sign))) => return Err(unreachable(ConnectStep::Auth, sign)),
            Ok(Ok(Ok(false))) => {
                let _ = handle.disconnect(Disconnect::ByApplication, "key refused", "en").await;
                return Err(ConnectOutcome::KeyRefused { public_key_line });
            }
            Ok(Ok(Ok(true))) => {}
        }
        Ok(SshSession { handle, negotiated })
    }

    pub fn is_closed(&self) -> bool {
        self.handle.is_closed()
    }

    pub async fn close(&self) {
        let _ = self.handle.disconnect(Disconnect::ByApplication, "", "en").await;
    }

    /// Runs `command` on a new channel. The link is the command's stdin and stdout; `ExecReport` says how it ended.
    pub async fn open_exec(&self, command: &str) -> io::Result<(Link, Arc<ExecReport>)> {
        let ExecParts { source, writer, half, report } = self.open_channel(command).await?;
        Ok((Link { read: Box::new(source), write: Box::new(ExecWrite { writer, _close: CloseOnDrop::new(half) }) as BoxWrite }, report))
    }

    /// Runs `command` on a new channel as blocking streams, for core-client's threads, with the closer that ends it from outside.
    async fn open_core_stream(&self, command: &str) -> io::Result<(CoreStream, Arc<ExecReport>)> {
        let runtime = tokio::runtime::Handle::current();
        let ExecParts { source, writer, half, report } = self.open_channel(command).await?;
        let closer = CloseOnDrop::new(half.clone());
        let stream = CoreStream {
            reader: Box::new(BlockingRead { runtime: runtime.clone(), source }),
            writer: Box::new(BlockingWrite { runtime, writer, _close: CloseOnDrop::new(half) }),
            shutdown: Box::new(move || drop(closer)),
            explain: None,
        };
        Ok((stream, report))
    }

    async fn open_channel(&self, command: &str) -> io::Result<ExecParts> {
        let channel = timeout(EXEC_TIMEOUT, self.handle.channel_open_session())
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the hub did not open a channel in time"))?
            .map_err(io::Error::other)?;
        channel.exec(true, command.as_bytes().to_vec()).await.map_err(io::Error::other)?;
        let (read, write) = channel.split();
        let (sink, source) = tokio::io::duplex(64 * 1024);
        let report = Arc::new(ExecReport::new());
        tokio::spawn(pump(read, sink, report.clone()));
        let writer: Pin<Box<dyn AsyncWrite + Send>> = Box::pin(write.make_writer());
        Ok(ExecParts { source, writer, half: Arc::new(write), report })
    }
}

struct ExecParts {
    source: DuplexStream,
    writer: Pin<Box<dyn AsyncWrite + Send>>,
    half: Arc<ChannelWriteHalf<Msg>>,
    report: Arc<ExecReport>,
}

/// How a channel's command ended, for the error a person reads when a link fails.
pub struct ExecReport {
    state: Mutex<ReportState>,
    finished: watch::Sender<bool>,
}

#[derive(Default)]
struct ReportState {
    exit: Option<u32>,
    stderr: String,
    refused: bool,
}

impl ExecReport {
    fn new() -> ExecReport {
        ExecReport { state: Mutex::default(), finished: watch::channel(false).0 }
    }

    /// The command's exit status, once the server sent it.
    pub fn exit_status(&self) -> Option<u32> {
        self.state.lock().unwrap().exit
    }

    /// The last of what the command wrote to stderr.
    pub fn stderr(&self) -> String {
        self.state.lock().unwrap().stderr.trim().to_owned()
    }

    pub fn refused(&self) -> bool {
        self.state.lock().unwrap().refused
    }

    /// Resolves when the channel has closed, so its exit status has arrived if it ever will.
    pub async fn finished(&self) {
        let _ = self.finished.subscribe().wait_for(|done| *done).await;
    }
}

async fn pump(mut read: ChannelReadHalf, mut sink: DuplexStream, report: Arc<ExecReport>) {
    while let Some(message) = read.wait().await {
        match message {
            ChannelMsg::Data { data } => {
                if sink.write_all(&data).await.is_err() {
                    break;
                }
            }
            ChannelMsg::ExtendedData { data, .. } => {
                let mut state = report.state.lock().unwrap();
                state.stderr.push_str(&String::from_utf8_lossy(&data));
                let excess = state.stderr.len().saturating_sub(4096);
                if excess > 0 {
                    let cut = (excess..).find(|i| state.stderr.is_char_boundary(*i)).unwrap_or(0);
                    state.stderr.drain(..cut);
                }
            }
            ChannelMsg::ExitStatus { exit_status } => report.state.lock().unwrap().exit = Some(exit_status),
            ChannelMsg::Failure => {
                report.state.lock().unwrap().refused = true;
                break;
            }
            ChannelMsg::Eof | ChannelMsg::Close => break,
            _ => {}
        }
    }
    // Dropping the sink ends the reader's stream. An exit status that comes after the EOF is still collected below.
    drop(sink);
    while let Some(message) = read.wait().await {
        match message {
            ChannelMsg::ExitStatus { exit_status } => report.state.lock().unwrap().exit = Some(exit_status),
            ChannelMsg::Close => break,
            _ => {}
        }
    }
    report.finished.send_replace(true);
}

/// Closes the channel when the last handle on it goes away, so a dropped RPC client or a closed terminal channel does not leave its
/// command running. It holds the runtime because the drop can come from any thread, such as core-client's writer thread.
struct CloseOnDrop {
    half: Arc<ChannelWriteHalf<Msg>>,
    runtime: tokio::runtime::Handle,
}

impl CloseOnDrop {
    fn new(half: Arc<ChannelWriteHalf<Msg>>) -> CloseOnDrop {
        CloseOnDrop { half, runtime: tokio::runtime::Handle::current() }
    }
}

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        let half = self.half.clone();
        self.runtime.spawn(async move {
            let _ = half.close().await;
        });
    }
}

/// An exec channel as blocking `Read`, for threads that are not in the runtime.
struct BlockingRead {
    runtime: tokio::runtime::Handle,
    source: DuplexStream,
}

impl io::Read for BlockingRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.runtime.block_on(self.source.read(buf))
    }
}

struct BlockingWrite {
    runtime: tokio::runtime::Handle,
    writer: Pin<Box<dyn AsyncWrite + Send>>,
    _close: CloseOnDrop,
}

impl io::Write for BlockingWrite {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.runtime.block_on(self.writer.write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.runtime.block_on(self.writer.flush())
    }
}

struct ExecWrite {
    writer: Pin<Box<dyn AsyncWrite + Send>>,
    _close: CloseOnDrop,
}

impl AsyncWrite for ExecWrite {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        self.writer.as_mut().poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.writer.as_mut().poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.writer.as_mut().poll_shutdown(cx)
    }
}

async fn tcp(addrs: &[std::net::SocketAddr]) -> io::Result<TcpStream> {
    let mut last = io::Error::other("no address to try");
    for addr in addrs {
        match TcpStream::connect(addr).await {
            Ok(stream) => return Ok(stream),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// One exec channel of `command` on an open session, as a [`Transport`] for the RPC client.
pub struct SshTransport {
    session: Arc<SshSession>,
    command: String,
}

impl SshTransport {
    pub fn daemon(session: Arc<SshSession>) -> SshTransport {
        SshTransport { session, command: REMOTE_DAEMON_COMMAND.to_owned() }
    }

    pub fn running(session: Arc<SshSession>, command: impl Into<String>) -> SshTransport {
        SshTransport { session, command: command.into() }
    }
}

impl Transport for SshTransport {
    async fn open(self) -> io::Result<Link> {
        Ok(self.session.open_exec(&self.command).await?.0)
    }
}

/// Opens daemon links over one ssh session, and a new session when the old one is gone. This is the hub's link factory.
pub struct SshLinks {
    /// The login, the pinned host key and the key comment. Its host and port are not used: each dial takes them from a route.
    target: Mutex<SshTarget>,
    routes: Vec<Route>,
    network: Mutex<NetworkKind>,
    route_in_use: Mutex<Option<usize>>,
    dial_timeout: Duration,
    signer: Arc<dyn KeySigner>,
    session: tokio::sync::Mutex<Option<Arc<SshSession>>>,
    negotiated: Mutex<Option<Negotiated>>,
}

impl SshLinks {
    /// Links to one address, which every network may use.
    pub fn new(target: SshTarget, signer: Arc<dyn KeySigner>) -> SshLinks {
        let route = Route { host: target.host.clone(), port: target.port, user: None, rule: RouteRule::AnyOtherNetwork };
        SshLinks::with_routes(target, vec![route], signer)
    }

    /// Links to a device with several addresses. The network starts as a Wi-Fi of unknown name, so every route that may fit is tried
    /// until the app says more with [`SshLinks::set_network`].
    pub fn with_routes(target: SshTarget, routes: Vec<Route>, signer: Arc<dyn KeySigner>) -> SshLinks {
        SshLinks {
            target: Mutex::new(target),
            routes,
            network: Mutex::new(NetworkKind::Wifi { ssid: None }),
            route_in_use: Mutex::new(None),
            dial_timeout: DIAL_TIMEOUT,
            signer,
            session: Default::default(),
            negotiated: Mutex::new(None),
        }
    }

    pub fn from_config(config: &DeviceConfig, signer: Arc<dyn KeySigner>) -> SshLinks {
        let target = SshTarget { host: String::new(), port: 0, user: config.user.clone(), pinned: config.pinned_host_key.clone(), key_comment: format!("ktrlr-ios {}", config.name) };
        SshLinks::with_routes(target, config.routes.clone(), signer)
    }

    /// How long a route may take to answer when other routes could be tried instead.
    pub fn with_dial_timeout(mut self, dial_timeout: Duration) -> SshLinks {
        self.dial_timeout = dial_timeout;
        self
    }

    /// The index of the route the live session uses.
    pub fn route_in_use(&self) -> Option<usize> {
        *self.route_in_use.lock().unwrap()
    }

    /// Tells the links what network the phone is on. A live session over a route that does not fit it is closed, so the hub's
    /// reconnect picks again.
    pub async fn set_network(&self, network: NetworkKind) {
        *self.network.lock().unwrap() = network.clone();
        let Some(in_use) = self.route_in_use() else { return };
        if choose_route(&self.routes, &network).contains(&in_use) {
            return;
        }
        if let Some(session) = self.session.lock().await.take() {
            session.close().await;
        }
        self.negotiated.lock().unwrap().take();
        self.route_in_use.lock().unwrap().take();
    }

    /// Trust `openssh` (`type base64`) as the hub's host key from now on.
    pub fn pin(&self, openssh: String) {
        self.target.lock().unwrap().pinned = Some(openssh);
    }

    pub fn has_pin(&self) -> bool {
        self.target.lock().unwrap().pinned.is_some()
    }

    /// What the live session negotiated.
    pub fn negotiated(&self) -> Option<Negotiated> {
        self.negotiated.lock().unwrap().clone()
    }

    /// A new session, replacing any open one.
    pub async fn establish(&self) -> Result<Arc<SshSession>, ConnectOutcome> {
        let mut slot = self.session.lock().await;
        if let Some(old) = slot.take() {
            old.close().await;
        }
        self.negotiated.lock().unwrap().take();
        self.route_in_use.lock().unwrap().take();
        let target = self.target.lock().unwrap().clone();
        let order = choose_route(&self.routes, &self.network.lock().unwrap());
        let dial = |at: usize, short: bool| {
            let route = &self.routes[at];
            let target = SshTarget { host: route.host.clone(), port: route.port, user: route.user.clone().unwrap_or_else(|| target.user.clone()), ..target.clone() };
            let signer = self.signer.clone();
            let limit = short.then_some(self.dial_timeout);
            async move { SshSession::connect_within(&target, signer, limit).await }
        };
        let (used, result) = dial_in_order(&order, dial).await;
        let session = Arc::new(result?);
        *self.route_in_use.lock().unwrap() = used;
        *self.negotiated.lock().unwrap() = Some(session.negotiated.clone());
        *slot = Some(session.clone());
        Ok(session)
    }

    async fn live(&self) -> Result<Arc<SshSession>, ConnectOutcome> {
        let current = self.session.lock().await.clone().filter(|session| !session.is_closed());
        match current {
            Some(session) => Ok(session),
            None => self.establish().await,
        }
    }

    async fn forget(&self, session: &Arc<SshSession>) {
        let mut slot = self.session.lock().await;
        if slot.as_ref().is_some_and(|current| Arc::ptr_eq(current, session)) {
            slot.take();
            self.route_in_use.lock().unwrap().take();
        }
        drop(slot);
        session.close().await;
    }

    pub async fn disconnect(&self) {
        if let Some(session) = self.session.lock().await.take() {
            session.close().await;
        }
        self.negotiated.lock().unwrap().take();
        self.route_in_use.lock().unwrap().take();
    }
}

impl LinkFactory for SshLinks {
    fn open(&self) -> Pin<Box<dyn Future<Output = io::Result<Link>> + Send + '_>> {
        Box::pin(async move {
            let session = self.live().await.map_err(|outcome| io::Error::other(outcome.describe()))?;
            match SshTransport::daemon(session.clone()).open().await {
                Ok(link) => Ok(link),
                Err(error) => {
                    // A session that cannot open a channel is dead, whatever the socket says: the next open starts over.
                    self.forget(&session).await;
                    Err(error)
                }
            }
        })
    }

    fn negotiated(&self) -> Option<(String, bool)> {
        SshLinks::negotiated(self).map(|n| (n.kex, n.post_quantum))
    }

    /// The session goes with the link that stopped answering. A socket that died while the phone slept still looks open, and a
    /// reconnect on it waits out `EXEC_TIMEOUT` before it dials again.
    fn unresponsive(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            let Some(session) = self.session.lock().await.take() else { return };
            self.route_in_use.lock().unwrap().take();
            // The goodbye may never leave a dead socket, so nothing waits for it.
            tokio::spawn(async move { session.close().await });
        })
    }
}

/// The terminal channel: a third exec channel, `ktrl core stdio`, on the live session. The hub opens it on a blocking thread, on first terminal.
impl CoreStreams for SshLinks {
    fn open(&self) -> io::Result<CoreStream> {
        let runtime = tokio::runtime::Handle::try_current().map_err(io::Error::other)?;
        let explain_runtime = runtime.clone();
        runtime.block_on(async {
            let session = self.live().await.map_err(|outcome| io::Error::other(outcome.describe()))?;
            match session.open_core_stream(REMOTE_CORE_COMMAND).await {
                Ok((mut stream, report)) => {
                    stream.explain = Some(Box::new(move || explain_exit(&explain_runtime, &report)));
                    Ok(stream)
                }
                Err(error) => {
                    self.forget(&session).await;
                    Err(error)
                }
            }
        })
    }
}

/// What a channel that ended early says about why: its stderr and exit status, once they have arrived. Empty when it said nothing.
fn explain_exit(runtime: &tokio::runtime::Handle, report: &ExecReport) -> String {
    runtime.block_on(async {
        let _ = timeout(EXIT_STATUS_WAIT, report.finished()).await;
    });
    let stderr = report.stderr();
    match (report.exit_status(), stderr.is_empty()) {
        (Some(127), _) => {
            if stderr.is_empty() {
                "ktrl is not installed on the hub".into()
            } else {
                stderr
            }
        }
        (Some(code), true) => format!("ktrl core stdio exited with {code}; the hub's ktrl may be too old for terminals"),
        (Some(code), false) => format!("ktrl core stdio exited with {code}: {stderr}"),
        (None, _) => stderr,
    }
}

/// Opens a channel on a session that has just authenticated and says hello to the daemon on it. This is what separates a hub that
/// is up from one that has no `ktrl` (or one this app cannot talk to).
pub async fn preflight(session: &Arc<SshSession>) -> Result<(), ConnectOutcome> {
    let (link, report) = session.open_exec(REMOTE_DAEMON_COMMAND).await.map_err(|e| unreachable(ConnectStep::Exec, e))?;
    let (client, _notices) = RpcClient::over(link);
    let hello = timeout(HELLO_TIMEOUT, client.hello()).await;
    drop(client);
    match hello {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(error)) if error.kind() != ktrlr_proto::ErrorKind::Unavailable => Err(ConnectOutcome::Incompatible { message: format!("the hub's ktrl refused hello: {}", error.message) }),
        failure => {
            let _ = timeout(EXIT_STATUS_WAIT, report.finished()).await;
            let stderr = report.stderr();
            if report.exit_status() == Some(127) {
                return Err(ConnectOutcome::Incompatible { message: if stderr.is_empty() { "ktrl is not installed on the hub".into() } else { stderr } });
            }
            if report.refused() {
                return Err(unreachable(ConnectStep::Exec, "the hub refused to run ktrl"));
            }
            let why = match failure {
                Ok(Err(error)) => error.message,
                _ => "no answer".into(),
            };
            let exit = report.exit_status().map(|code| format!(" (exit {code})")).unwrap_or_default();
            Err(unreachable(ConnectStep::Hello, if stderr.is_empty() { format!("{why}{exit}") } else { format!("{why}{exit}: {stderr}") }))
        }
    }
}

/// Connects a fresh session, runs the preflight and describes the result. The session stays open in `links` on success.
pub async fn connect(links: &SshLinks) -> ConnectOutcome {
    let session = match links.establish().await {
        Ok(session) => session,
        Err(outcome) => return outcome,
    };
    if let Err(outcome) = preflight(&session).await {
        links.forget(&session).await;
        return outcome;
    }
    let Negotiated { kex, post_quantum, host_key } = session.negotiated.clone();
    ConnectOutcome::Connected { kex, post_quantum, host_key }
}

impl Hub {
    async fn connect_with(&self, retry_unreachable: bool) -> ConnectOutcome {
        let Some(links) = self.ssh.get().cloned() else {
            return unreachable(ConnectStep::Tcp, "this hub has no ssh link");
        };
        self.inner().stop(false);
        let outcome = connect(&links).await;
        match &outcome {
            ConnectOutcome::Connected { .. } => self.inner().begin(None),
            // Without a pin the next attempt could only end in the trust question, which is the person's to answer.
            ConnectOutcome::Unreachable { .. } if retry_unreachable && links.has_pin() => self.inner().begin(Some(outcome.describe())),
            _ => {}
        }
        outcome
    }

    /// A hub over ssh links the caller built, with its own timing: the tests use it to retry at once.
    pub fn over_ssh_with(links: Arc<SshLinks>, listener: Arc<dyn HubListener>, cache: Option<PathBuf>, options: HubOptions) -> Arc<Hub> {
        let hub = Hub::new_with(links.clone(), Some(links.clone()), listener, cache, options);
        hub.ssh.set(links).ok().expect("a new hub has no ssh link yet");
        hub
    }
}

#[uniffi::export]
impl Hub {
    /// A hub over ssh to `config`'s host. Nothing connects until `connect`. `cache_path` is where the last snapshot persists.
    /// Terminals open a third exec channel running `ktrl core stdio` when the first one is opened, and close it with the last.
    #[uniffi::constructor]
    pub fn over_ssh(config: DeviceConfig, signer: Arc<dyn KeySigner>, cache_path: Option<String>, listener: Arc<dyn HubListener>) -> Arc<Hub> {
        Hub::over_ssh_with(Arc::new(SshLinks::from_config(&config, signer)), listener, cache_path.map(PathBuf::from), HubOptions { read_names: true, ..HubOptions::default() })
    }

    /// The index in `DeviceConfig.routes` of the address the live link uses. None while there is no link.
    pub fn route_in_use(&self) -> Option<u32> {
        self.ssh.get()?.route_in_use().map(|at| at as u32)
    }

    /// Trusts `openssh` (`HostKey.openssh` of a `HostKeyUnknown`) as this hub's host key. The next `connect` checks against it.
    pub fn pin_host_key(&self, openssh: String) {
        if let Some(links) = self.ssh.get() {
            links.pin(openssh);
        }
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl Hub {
    /// Opens the ssh session, checks the host key against the pinned one, authenticates with the device key and checks that the
    /// hub runs a `ktrl` that answers hello. On `Connected` the hub starts following the daemon, as `start` does.
    pub async fn connect(&self) -> ConnectOutcome {
        self.connect_with(false).await
    }

    /// As `connect`, for the hub the app lives on. A hub whose host key is pinned and that cannot be reached now (it sleeps, or
    /// this network has no way to it yet) is tried again with the backoff of a dropped link, and at once on `wake`; the listener
    /// hears the link when it comes up. Every other outcome waits for the person, as with `connect`.
    pub async fn connect_and_retry(&self) -> ConnectOutcome {
        self.connect_with(true).await
    }

    /// What network the phone is on now. The next connect dials the routes that fit it, and a live link over a route that does not
    /// fit it is closed so the hub reconnects. Call `wake` after it.
    pub async fn set_network(&self, network: NetworkKind) {
        if let Some(links) = self.ssh.get() {
            links.set_network(network).await;
        }
    }

    /// Ends the link and closes the ssh session.
    pub async fn disconnect(&self) {
        self.inner().stop(true);
        if let Some(links) = self.ssh.get() {
            links.disconnect().await;
        }
    }
}
