//! A russh server for tests and the demo hub: public-key auth against a list of keys, and each exec request handed to a backend
//! that returns the command's two byte streams (or an exit code). It is test code: it trusts whoever holds an authorized key and
//! runs whatever its backend runs.

#![allow(dead_code)]

use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::ssh_key::{HashAlg, PrivateKey, PublicKey};
use russh::server::{self, Auth, Handler, Msg, Server as _, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId, Preferred, kex};
use std::borrow::Cow;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

pub type Reader = Box<dyn AsyncRead + Send + Unpin>;
pub type Writer = Box<dyn AsyncWrite + Send + Unpin>;

pub enum ExecResult {
    /// The command runs: its stdout, and its stdin.
    Run(Reader, Writer),
    /// The command ends at once with this status and this on stderr.
    Exit { code: u32, stderr: String },
}

pub trait Exec: Send + Sync + 'static {
    fn exec(&self, command: &str) -> ExecResult;
}

/// A made-up host key that is the same on every run: the demo hub's key must not change between starts, and tests need two
/// different ones.
pub fn host_key(seed: u8) -> PrivateKey {
    PrivateKey::from(Ed25519Keypair::from_seed(&[seed; 32]))
}

pub fn fingerprint(key: &PrivateKey) -> String {
    key.public_key().fingerprint(HashAlg::Sha256).to_string()
}

/// `type base64`, no comment.
pub fn openssh(key: &PrivateKey) -> String {
    let mut public = key.public_key().clone();
    public.set_comment("");
    public.to_openssh().unwrap().trim().to_owned()
}

pub struct Spec {
    pub host_key: PrivateKey,
    pub authorized: Vec<PublicKey>,
    /// An authorized_keys file read again at every attempt, so a key can be added while the server runs.
    pub authorized_file: Option<std::path::PathBuf>,
    /// The server's key exchange list; None keeps russh's default, which has the ML-KEM hybrid.
    pub kex: Option<Vec<kex::Name>>,
    pub exec: Arc<dyn Exec>,
}

#[derive(Default)]
pub struct Stats {
    /// Every ssh connection the server accepted.
    pub sessions: AtomicUsize,
    /// The auth methods clients tried, in order: `none` and `publickey`.
    pub auth: Mutex<Vec<String>>,
    /// Every exec command line.
    pub commands: Mutex<Vec<String>>,
    channels: Mutex<Vec<(server::Handle, ChannelId)>>,
}

impl Spec {
    fn allows(&self, key: &PublicKey) -> bool {
        let listed = |allowed: &PublicKey| allowed.key_data() == key.key_data();
        if self.authorized.iter().any(listed) {
            return true;
        }
        let Some(path) = &self.authorized_file else { return false };
        std::fs::read_to_string(path).is_ok_and(|text| text.lines().filter_map(|line| PublicKey::from_openssh(line.trim()).ok()).any(|allowed| listed(&allowed)))
    }
}

pub struct Running {
    pub addr: SocketAddr,
    pub stats: Arc<Stats>,
    task: tokio::task::JoinHandle<()>,
}

impl Running {
    /// Closes every exec channel the server has open, leaving the ssh sessions up.
    pub async fn drop_exec_channels(&self) {
        let channels: Vec<_> = self.stats.channels.lock().unwrap().drain(..).collect();
        for (handle, id) in channels {
            let _ = handle.close(id).await;
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Clone)]
struct Listener {
    spec: Arc<Spec>,
    stats: Arc<Stats>,
}

pub async fn start(spec: Spec, bind: &str) -> Running {
    serve(spec, TcpListener::bind(bind).await.expect("the test server binds"))
}

pub fn serve(spec: Spec, listener: TcpListener) -> Running {
    let addr = listener.local_addr().unwrap();
    let mut preferred = Preferred::default();
    if let Some(order) = &spec.kex {
        preferred.kex = Cow::Owned(order.clone());
    }
    let config = Arc::new(server::Config {
        keys: vec![spec.host_key.clone()],
        preferred,
        auth_rejection_time: Duration::from_millis(1),
        auth_rejection_time_initial: Some(Duration::ZERO),
        inactivity_timeout: Some(Duration::from_secs(3600)),
        ..server::Config::default()
    });
    let stats = Arc::new(Stats::default());
    let mut server = Listener { spec: Arc::new(spec), stats: stats.clone() };
    let task = tokio::spawn(async move {
        let _ = server.run_on_socket(config, &listener).await;
    });
    Running { addr, stats, task }
}

impl server::Server for Listener {
    type Handler = Connection;

    fn new_client(&mut self, _peer: Option<SocketAddr>) -> Connection {
        self.stats.sessions.fetch_add(1, Ordering::SeqCst);
        Connection { spec: self.spec.clone(), stats: self.stats.clone(), stdin: HashMap::new(), channels: HashMap::new() }
    }
}

pub struct Connection {
    spec: Arc<Spec>,
    stats: Arc<Stats>,
    stdin: HashMap<ChannelId, mpsc::UnboundedSender<Vec<u8>>>,
    /// Kept so a channel stays open until its command ends.
    channels: HashMap<ChannelId, Channel<Msg>>,
}

impl Handler for Connection {
    type Error = russh::Error;

    async fn auth_none(&mut self, _user: &str) -> Result<Auth, Self::Error> {
        self.stats.auth.lock().unwrap().push("none".into());
        Ok(Auth::reject())
    }

    async fn auth_publickey(&mut self, _user: &str, key: VerifiedPublicKey<'_>) -> Result<Auth, Self::Error> {
        self.stats.auth.lock().unwrap().push("publickey".into());
        let known = self.spec.allows(key.public_key);
        Ok(if known { Auth::Accept } else { Auth::reject() })
    }

    async fn channel_open_session(&mut self, channel: Channel<Msg>, reply: server::ChannelOpenHandle, _session: &mut Session) -> Result<(), Self::Error> {
        self.channels.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn exec_request(&mut self, id: ChannelId, data: &[u8], session: &mut Session) -> Result<(), Self::Error> {
        let command = String::from_utf8_lossy(data).into_owned();
        self.stats.commands.lock().unwrap().push(command.clone());
        session.channel_success(id)?;
        let handle = session.handle();
        self.stats.channels.lock().unwrap().push((handle.clone(), id));
        match self.spec.exec.exec(&command) {
            ExecResult::Exit { code, stderr } => {
                tokio::spawn(async move {
                    if !stderr.is_empty() {
                        let _ = handle.extended_data(id, 1, stderr.into_bytes()).await;
                    }
                    let _ = handle.exit_status_request(id, code).await;
                    let _ = handle.eof(id).await;
                    let _ = handle.close(id).await;
                });
            }
            ExecResult::Run(mut stdout, mut stdin) => {
                let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
                self.stdin.insert(id, tx);
                tokio::spawn(async move {
                    while let Some(chunk) = rx.recv().await {
                        if stdin.write_all(&chunk).await.is_err() || stdin.flush().await.is_err() {
                            return;
                        }
                    }
                    let _ = stdin.shutdown().await;
                });
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16 * 1024];
                    loop {
                        match stdout.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if handle.data(id, buf[..n].to_vec()).await.is_err() {
                                    return;
                                }
                            }
                        }
                    }
                    let _ = handle.exit_status_request(id, 0).await;
                    let _ = handle.eof(id).await;
                    let _ = handle.close(id).await;
                });
            }
        }
        Ok(())
    }

    async fn data(&mut self, id: ChannelId, data: &[u8], _session: &mut Session) -> Result<(), Self::Error> {
        if let Some(stdin) = self.stdin.get(&id) {
            let _ = stdin.send(data.to_vec());
        }
        Ok(())
    }

    async fn channel_eof(&mut self, id: ChannelId, _session: &mut Session) -> Result<(), Self::Error> {
        self.stdin.remove(&id);
        Ok(())
    }

    async fn channel_close(&mut self, id: ChannelId, _session: &mut Session) -> Result<(), Self::Error> {
        self.stdin.remove(&id);
        self.channels.remove(&id);
        Ok(())
    }
}
