//! A running server: the listener, the config watch that moves or retunes it, and its shutdown.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use anyhow::Context;
use share_mailbox::{Activity, MailboxConfig, MailboxServer};
use tokio::sync::{Semaphore, mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::auth::{Auth, system_clock};
use crate::config::{self, Applied, Config, Reloader};
use crate::http::{AppState, Limits, router};
use crate::live::Hub;
use crate::mailer::Outbox;
use crate::push::{Apns, Relay};
use crate::store::Store;
use crate::usercontent::FrameKey;

/// Applies a new log filter. The binary swaps its global subscriber's filter; tests pass none, because a
/// process installs one global subscriber and tests start many servers.
pub type OnLog = Box<dyn Fn(&str) + Send + Sync>;

pub struct Server {
    addr: watch::Receiver<SocketAddr>,
    config: watch::Receiver<Arc<Config>>,
    store: Store,
    auth: Auth,
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<()>,
    /// The outbox and the sweeper: stopped with the server.
    workers: Vec<JoinHandle<()>>,
    live: Hub,
    codes: MailboxServer,
    _watcher: ktrlr_config_watch::Watch,
}

impl Server {
    /// Opens the data folder, migrates the database, binds `listen` and starts serving. A bad `cloud.json`
    /// fails the start: there is no last good config to keep yet.
    pub async fn start(data: &Path, on_log: Option<OnLog>) -> anyhow::Result<Server> {
        Server::start_with(data, on_log, MailboxConfig::default()).await
    }

    /// `start` with the limits of the `/codes` code server set by the caller. They are no `cloud.json` key: a server
    /// runs the defaults, and tests need shorter deadlines and smaller caps.
    pub async fn start_with(data: &Path, on_log: Option<OnLog>, codes: MailboxConfig) -> anyhow::Result<Server> {
        Server::start_with_apns(data, on_log, codes, Apns::default()).await
    }

    /// `start_with` with another Apple for push, which tests need. No `cloud.json` key sets it.
    pub async fn start_with_apns(data: &Path, on_log: Option<OnLog>, codes: MailboxConfig, apns: Apns) -> anyhow::Result<Server> {
        std::fs::create_dir_all(data).with_context(|| format!("cannot create {}", data.display()))?;
        let config = Arc::new(config::load(data).map_err(anyhow::Error::msg)?);
        for warning in config.warnings() {
            tracing::warn!("{warning}");
        }
        let store = Store::open(data)?;
        let listener = config.listen_addr().and_then(config::bind).map_err(anyhow::Error::msg)?;

        let (config_tx, config_rx) = watch::channel(config.clone());
        let (applied_tx, applied_rx) = mpsc::unbounded_channel();
        let watcher = Reloader::new(data, config.clone(), applied_tx, config_tx).start()?;

        let (addr_tx, addr_rx) = watch::channel(listener.local_addr()?);
        let (stop_tx, stop_rx) = oneshot::channel();
        let clock = system_clock();
        let auth = Auth::new(store.clone(), config_rx.clone(), clock.clone(), crate::auth::load_code_key(data)?);
        let live = Hub::default();
        let frames = FrameKey::load_or_create(data)?;
        let codes = MailboxServer::new(codes);
        let relay = Relay::new(data, apns)?;
        relay.check(&config);
        let app = router(AppState {
            store: store.clone(),
            config: config_rx.clone(),
            auth: auth.clone(),
            limits: Arc::new(Limits::default()),
            clock: clock.clone(),
            live: live.clone(),
            frames,
            codes: codes.clone(),
            relay: relay.clone(),
        });
        let workers = vec![
            tokio::spawn(Outbox { auth: auth.clone(), store: store.clone(), config: config_rx.clone(), data: data.to_path_buf(), clock: clock.clone() }.run()),
            tokio::spawn(sweep(auth.clone())),
            tokio::spawn(check_push(relay, config_rx.clone())),
            tokio::spawn(watch_codes(codes.clone())),
        ];
        let task = tokio::spawn(supervise(app, listener, config_rx.clone(), addr_tx, applied_rx, stop_rx, on_log));
        tracing::info!(addr = %*addr_rx.borrow(), data = %data.display(), "ktrlr-cloud serving");
        Ok(Server { addr: addr_rx, config: config_rx, store, auth, stop: Some(stop_tx), live, codes, task, workers, _watcher: watcher })
    }

    /// Where the server listens now. It changes when an edit moves `listen`.
    pub fn local_addr(&self) -> SocketAddr {
        *self.addr.borrow()
    }

    pub fn addr_changes(&self) -> watch::Receiver<SocketAddr> {
        self.addr.clone()
    }

    pub fn config(&self) -> Arc<Config> {
        self.config.borrow().clone()
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn auth(&self) -> &Auth {
        &self.auth
    }

    /// Stops taking connections and waits for the open requests to finish.
    pub async fn stop(mut self) {
        self.live.close();
        // Upgraded connections are no longer the listener's: it cannot wait for them, so end them here.
        self.codes.shutdown();
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let _ = (&mut self.task).await;
        for worker in &self.workers {
            worker.abort();
        }
    }
}

async fn check_push(relay: Relay, mut config: watch::Receiver<Arc<Config>>) {
    while config.changed().await.is_ok() {
        let edited = config.borrow_and_update().clone();
        relay.check(&edited);
    }
}

const SWEEP_EVERY: std::time::Duration = std::time::Duration::from_secs(60);

async fn sweep(auth: Auth) {
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + SWEEP_EVERY, SWEEP_EVERY);
    loop {
        tick.tick().await;
        let auth = auth.clone();
        match tokio::task::spawn_blocking(move || auth.sweep()).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::error!(error = %e, "sweep failed"),
            Err(e) => tracing::error!(error = %e, "sweep failed"),
        }
    }
}

const WATCH_CODES_EVERY: std::time::Duration = std::time::Duration::from_secs(60);
/// Missed opens a minute that are worth a warning: the rate at which new share codes get a fourth digit.
const WARN_MISSES: u64 = 5;
/// Codes a minute that a guest opened and did not pair with.
const WARN_BURNS: u64 = 5;

/// Warns, once a minute at most, that someone may be sweeping the share codes.
async fn watch_codes(codes: MailboxServer) {
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + WATCH_CODES_EVERY, WATCH_CODES_EVERY);
    loop {
        tick.tick().await;
        let Activity { opens, misses, burns } = codes.take_activity();
        if misses >= WARN_MISSES || burns >= WARN_BURNS {
            tracing::warn!(opens, misses, burns, "many share codes were missed or burned in the last minute");
        }
    }
}

/// Serves on one listener until an edit moves `listen`; then the old listener drains in the background while the
/// new one, already bound by the reload, takes over.
async fn supervise(
    app: axum::Router,
    first: std::net::TcpListener,
    config: watch::Receiver<Arc<Config>>,
    addr: watch::Sender<SocketAddr>,
    mut applied: mpsc::UnboundedReceiver<Applied>,
    mut stop: oneshot::Receiver<()>,
    on_log: Option<OnLog>,
) {
    let mut next = Some(first);
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    while let Some(std_listener) = next.take() {
        let listener = match tokio::net::TcpListener::from_std(std_listener) {
            Ok(listener) => listener,
            Err(e) => {
                tracing::error!(error = %e, "cannot serve on the new listener");
                return;
            }
        };
        if let Ok(local) = listener.local_addr() {
            addr.send_replace(local);
            tracing::info!(addr = %local, "listening");
        }
        let (drain_tx, drain_rx) = oneshot::channel::<()>();
        let serving = tokio::spawn(serve(listener, app.clone(), config.clone(), slots.clone(), drain_rx));
        loop {
            tokio::select! {
                _ = &mut stop => {
                    let _ = drain_tx.send(());
                    let _ = serving.await;
                    return;
                }
                edit = applied.recv() => {
                    let Some(edit) = edit else {
                        // The watch is gone; keep serving on the last good settings until stopped.
                        let _ = (&mut stop).await;
                        let _ = drain_tx.send(());
                        let _ = serving.await;
                        return;
                    };
                    if let Some(on_log) = &on_log {
                        on_log(&edit.config.log);
                    }
                    if let Some(moved) = edit.listener {
                        let _ = drain_tx.send(());
                        next = Some(moved);
                        break;
                    }
                }
            }
        }
    }
}

/// Open connections at once, over all listeners. An event stream holds one for as long as its page is open. There is no cap per address,
/// since behind a proxy every connection has the proxy's. `/codes` counts its own connections: one that upgraded gives its place back here.
const MAX_CONNECTIONS: usize = 1024;

/// How long to wait after a failed accept, such as one past the open-file limit, before the next.
const ACCEPT_BACKOFF: std::time::Duration = std::time::Duration::from_secs(1);

/// Serves `app` until `drain` fires, then waits for the open connections to finish. A connection that upgraded (`/codes`)
/// is finished from here: it belongs to its own task, which `MailboxServer::shutdown` ends.
///
/// Not hyper-util's `GracefulShutdown`: it cannot watch a connection that takes upgrades.
///
/// Not `axum::serve`: it gives hyper no timer, so hyper's header timeout never runs and a client that sends its
/// headers a byte at a time holds a connection for ever (security finding 12).
async fn serve(listener: tokio::net::TcpListener, app: axum::Router, config: watch::Receiver<Arc<Config>>, slots: Arc<Semaphore>, drain: oneshot::Receiver<()>) {
    use axum::extract::ConnectInfo;
    use hyper_util::rt::{TokioIo, TokioTimer};
    use tower::ServiceExt;

    // Draining: true tells each connection to finish its request and close. A connection holds its receiver until it
    // ends, so `closed()` below completes when the last one is gone.
    let draining = watch::channel(false).0;
    tokio::pin!(drain);
    loop {
        if slots.available_permits() == 0 {
            tracing::debug!("{MAX_CONNECTIONS} connections are open: the next one waits");
        }
        let slot = tokio::select! {
            slot = slots.clone().acquire_owned() => slot.expect("nothing closes the slots"),
            _ = &mut drain => break,
        };
        let (stream, peer) = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(accepted) => accepted,
                Err(e) => {
                    tracing::debug!(error = %e, "accept failed");
                    tokio::time::sleep(ACCEPT_BACKOFF).await;
                    continue;
                }
            },
            _ = &mut drain => break,
        };
        let app = app.clone();
        let service = hyper::service::service_fn(move |mut request: hyper::Request<hyper::body::Incoming>| {
            request.extensions_mut().insert(ConnectInfo::<SocketAddr>(peer));
            app.clone().oneshot(request)
        });
        let headers = config.borrow().timeouts.headers();
        // with_upgrades: `/codes` takes its connection over after the 101.
        let connection = hyper::server::conn::http1::Builder::new().timer(TokioTimer::new()).header_read_timeout(headers).serve_connection(TokioIo::new(stream), service).with_upgrades();
        let mut drain_signal = draining.subscribe();
        tokio::spawn(async move {
            let mut connection = std::pin::pin!(connection);
            let ended = tokio::select! {
                ended = connection.as_mut() => ended,
                _ = drain_signal.changed() => {
                    connection.as_mut().graceful_shutdown();
                    connection.as_mut().await
                }
            };
            if let Err(e) = ended {
                tracing::debug!(error = %e, "connection ended");
            }
            drop(slot);
        });
    }
    drop(listener);
    draining.send_replace(true);
    draining.closed().await;
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    use super::*;

    #[test]
    fn open_pages_alone_leave_half_the_connections_for_everyone_else() {
        let (streams, connections) = (crate::live::STREAMS_TOTAL, MAX_CONNECTIONS);
        assert!(streams <= connections / 2, "{streams} streams, {connections} connections");
    }

    #[tokio::test]
    async fn a_connection_past_the_cap_waits_until_another_ends_and_a_full_server_still_stops() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = axum::Router::new().route("/", axum::routing::get(|| async { "hello" }));
        // An idle connection must not end by itself while the test waits for the server to stop.
        let timeouts = crate::config::Timeouts { headers: 3600, ..Default::default() };
        let (_config_tx, config) = watch::channel(Arc::new(Config { timeouts, ..Config::default() }));
        let slots = Arc::new(Semaphore::new(2));
        let (drain, drained) = oneshot::channel();
        let serving = tokio::spawn(serve(listener, app, config, slots.clone(), drained));

        let ask = async || {
            let mut stream = TcpStream::connect(addr).await.unwrap();
            stream.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
            stream
        };
        let answered = async |stream: &mut TcpStream| {
            let mut first = [0; 12];
            stream.read_exact(&mut first).await.unwrap();
            assert_eq!(&first, b"HTTP/1.1 200");
        };
        let (mut one, mut two) = (ask().await, ask().await);
        answered(&mut one).await;
        answered(&mut two).await;
        let mut three = ask().await;
        // timing: nothing answers inside this window
        assert!(tokio::time::timeout(std::time::Duration::from_millis(300), three.read_u8()).await.is_err(), "a third connection got in");
        drop(one);
        answered(&mut three).await;

        let _four = ask().await;
        drain.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(60), serving).await.expect("a full server did not stop").unwrap();
    }
}
