//! The iroh endpoint a daemon opens while it hosts or joins a share. It is built from an empty builder: no address
//! lookup and no relay unless the daemon's config names one, so it never contacts n0's servers.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::endpoint::{AfterHandshakeOutcome, Builder, Connection, EndpointHooks, VarInt};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMap, RelayMode, RelayUrl, Watcher};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::link::{Link, LinkError};

/// The share wire protocol's ALPN. A new major version gets a new one.
pub const ALPN: &[u8] = b"ktrlr/share/1";

/// What a peer that is not on the allow list hears when the handshake ends.
const NOT_INVITED: u32 = 403;

/// How long an incoming connection gets to finish its handshake and open its stream.
const HANDSHAKE_WAIT: Duration = Duration::from_secs(10);

/// Handshakes in flight at once. Anyone who learns the endpoint's address can start one, so they are capped.
const MAX_PENDING_HANDSHAKES: usize = 16;

/// Accepted links waiting for `accept`.
const ACCEPTED_QUEUE: usize = 8;

/// How long `addr` waits for the relay or the sockets to give the endpoint an address to share.
const ADDR_WAIT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerAddr(pub EndpointAddr);

impl PeerAddr {
    pub fn id(&self) -> EndpointId {
        self.0.id
    }
}

#[derive(Clone, Debug, Default)]
pub struct EndpointConfig {
    relay: Option<RelayUrl>,
    relay_only: bool,
    loopback: bool,
    insecure_relay_tls: bool,
}

impl EndpointConfig {
    /// `relay` carries the traffic when the two machines find no direct path; none means direct paths only.
    pub fn new(relay: Option<RelayUrl>) -> EndpointConfig {
        EndpointConfig { relay, ..EndpointConfig::default() }
    }

    /// No IP sockets: every byte goes through the relay.
    pub fn relay_only(mut self) -> EndpointConfig {
        self.relay_only = true;
        self
    }

    /// Binds 127.0.0.1 only, so a test reaches nothing past this machine.
    pub fn loopback(mut self) -> EndpointConfig {
        self.loopback = true;
        self
    }

    /// Trusts any relay certificate, for iroh's self-signed test relay.
    #[cfg(any(test, feature = "test-utils"))]
    pub fn insecure_relay_tls(mut self) -> EndpointConfig {
        self.insecure_relay_tls = true;
        self
    }
}

/// The endpoint ids that may finish a handshake with this endpoint, in either direction. Ids get here only through a
/// sealed pairing.
#[derive(Debug, Clone, Default)]
struct AllowList(Arc<Mutex<BTreeSet<EndpointId>>>);

impl EndpointHooks for AllowList {
    async fn after_handshake<'a>(&'a self, conn: &'a Connection) -> AfterHandshakeOutcome {
        if self.0.lock().unwrap().contains(&conn.remote_id()) {
            AfterHandshakeOutcome::accept()
        } else {
            AfterHandshakeOutcome::Reject { error_code: VarInt::from_u32(NOT_INVITED), reason: b"not invited".to_vec() }
        }
    }
}

pub struct ShareEndpoint {
    endpoint: Endpoint,
    allowed: AllowList,
    has_relay: bool,
    direct: bool,
    accepted: tokio::sync::Mutex<mpsc::Receiver<Link>>,
    acceptor: tokio::task::JoinHandle<()>,
}

impl ShareEndpoint {
    pub async fn bind(config: &EndpointConfig) -> Result<ShareEndpoint, LinkError> {
        let allowed = AllowList::default();
        let mut builder = Builder::empty().crypto_provider(iroh::tls::default_provider()).alpns(vec![ALPN.to_vec()]).hooks(allowed.clone());
        if let Some(relay) = &config.relay {
            builder = builder.relay_mode(RelayMode::Custom(RelayMap::from(relay.clone())));
        }
        if config.relay_only || config.loopback {
            builder = builder.clear_ip_transports();
        }
        if config.loopback && !config.relay_only {
            builder = builder.bind_addr("127.0.0.1:0").map_err(|e| LinkError::Bind(e.to_string()))?;
        }
        if config.insecure_relay_tls {
            #[cfg(any(test, feature = "test-utils"))]
            {
                builder = builder.ca_tls_config(iroh::tls::CaTlsConfig::insecure_skip_verify());
            }
        }
        let endpoint = builder.bind().await.map_err(|e| LinkError::Bind(e.to_string()))?;
        let (tx, rx) = mpsc::channel(ACCEPTED_QUEUE);
        let acceptor = tokio::spawn(accept_loop(endpoint.clone(), tx));
        Ok(ShareEndpoint { endpoint, allowed, has_relay: config.relay.is_some(), direct: !config.relay_only, accepted: tokio::sync::Mutex::new(rx), acceptor })
    }

    pub fn id(&self) -> EndpointId {
        self.endpoint.id()
    }

    /// The address to hand the peer through the sealed pairing: the relay once connected to it, and the direct
    /// sockets once bound. A relay that does not answer in time leaves the direct addresses, which may still work.
    pub async fn addr(&self) -> Result<PeerAddr, LinkError> {
        let ready = |addr: &EndpointAddr| (!self.has_relay || addr.relay_urls().next().is_some()) && (!self.direct || addr.ip_addrs().next().is_some());
        let mut watcher = self.endpoint.watch_addr();
        let wait = async {
            loop {
                if ready(&watcher.get()) {
                    return;
                }
                if watcher.updated().await.is_err() {
                    return;
                }
            }
        };
        let _ = tokio::time::timeout(ADDR_WAIT, wait).await;
        let addr = self.endpoint.addr();
        if addr.addrs.is_empty() {
            return Err(LinkError::Bind("no address to share: no relay answered and no socket is bound".into()));
        }
        Ok(PeerAddr(addr))
    }

    /// Lets this endpoint id finish a handshake, in either direction. Every other id is closed as soon as its handshake
    /// ends.
    pub fn allow(&self, peer: EndpointId) {
        self.allowed.0.lock().unwrap().insert(peer);
    }

    /// Refuses this id's next handshakes. A connection it already has stays open: close its `Link` too.
    pub fn forget(&self, peer: EndpointId) {
        self.allowed.0.lock().unwrap().remove(&peer);
    }

    /// The next connection from an allowed peer whose stream is open. Each handshake runs on its own, so a slow or
    /// silent dialer holds up nobody else; connections that fail or that the allow list refuses never show here.
    pub async fn accept(&self) -> Result<Link, LinkError> {
        self.accepted.lock().await.recv().await.ok_or(LinkError::Closed)
    }

    /// Dials a peer from a pairing. The peer must have been allowed too.
    pub async fn dial(&self, peer: &PeerAddr) -> Result<Link, LinkError> {
        let conn = self.endpoint.connect(peer.0.clone(), ALPN).await.map_err(|e| LinkError::Connect(e.to_string()))?;
        Link::dialed(conn).await
    }

    pub async fn close(self) {
        self.acceptor.abort();
        self.endpoint.close().await;
    }
}

impl Drop for ShareEndpoint {
    fn drop(&mut self) {
        self.acceptor.abort();
    }
}

async fn accept_loop(endpoint: Endpoint, accepted: mpsc::Sender<Link>) {
    let pending = Arc::new(AtomicUsize::new(0));
    while let Some(incoming) = endpoint.accept().await {
        if pending.load(Ordering::SeqCst) >= MAX_PENDING_HANDSHAKES {
            tracing::debug!("too many share handshakes at once: one dropped");
            continue;
        }
        let Ok(accepting) = incoming.accept() else { continue };
        pending.fetch_add(1, Ordering::SeqCst);
        let (pending, accepted) = (pending.clone(), accepted.clone());
        tokio::spawn(async move {
            let opened = tokio::time::timeout(HANDSHAKE_WAIT, async {
                let conn = accepting.await.map_err(|e| LinkError::Connect(e.to_string()))?;
                Link::accepted(conn).await
            })
            .await;
            pending.fetch_sub(1, Ordering::SeqCst);
            match opened {
                Ok(Ok(link)) => {
                    let _ = accepted.send(link).await;
                }
                Ok(Err(e)) => tracing::debug!(error = %e, "a share connection failed before its stream opened"),
                Err(_) => tracing::debug!("a share connection did not finish its handshake and open a stream in time"),
            }
        });
    }
}
