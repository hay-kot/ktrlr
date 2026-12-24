//! The code server (mailbox) for session sharing: nameplates in memory, two WebSocket connections per nameplate, a few
//! small messages relayed between them. Rooms hold a host's invite link: one listener, and guests that knock one at a
//! time and are handed a nameplate. It sees the nameplate and opaque bodies, never the code's words.
//!
//! This is a library: Ktrlr Cloud mounts it at `/codes`. The host does the HTTP upgrade and tells the server which
//! client it faces. For each upgrade request it calls [`MailboxServer::admit`] with the client's [`RateKey`], answers
//! the WebSocket handshake, and hands the upgraded stream to [`MailboxServer::run_connection`]. The server keeps all
//! state in memory and writes nothing to a database or a disk. The host also refuses any request that carries an `Origin`
//! header: the app and `ktrl` send none, a browser always does.

mod connection;
mod plates;
pub mod proto;
mod rate;
mod rooms;
mod types;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::watch;
use tokio::time::Instant;
use tokio_websockets::{Limits, ServerBuilder, WebSocketStream};

pub use proto::RefuseWhy;
pub use rate::{RateKey, RateLimit};

/// Locks `mutex` even when a task panicked while it held it. The counts and nameplates behind these locks are updated
/// in single steps that leave them consistent, and `Admission::drop` runs while a panic unwinds: a second panic there
/// would abort the process, and every later connection would fail on the poisoned lock.
pub(crate) fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
pub use types::{MailboxError, Mood, Nameplate, Phase, Side};

/// When new nameplates get more digits: at this many live ones, or at this many missed opens in the last ten minutes.
/// The server counts at most 500 missed opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WidenAt {
    pub live: usize,
    pub misses: usize,
}

/// What guests did since the last [`MailboxServer::take_activity`]. Counts only, so a log line made from it names no
/// address and no code.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    pub opens: u64,
    /// Opens of a nameplate that was not live or already had its guest.
    pub misses: u64,
    /// Nameplates that a guest opened and that ended with no happy close. A hostile guest can send that close itself, so
    /// this can read too low.
    pub burns: u64,
}

#[derive(Clone, Debug)]
pub struct MailboxConfig {
    /// How long a nameplate lives after it was allocated.
    pub plate_ttl: Duration,
    /// Allocate and open requests per key.
    pub rate: RateLimit,
    /// How long a new connection may take, from [`MailboxServer::admit`], to upgrade and ask for a nameplate. One
    /// deadline for both ([`Admission::handshake_deadline`]).
    pub handshake_timeout: Duration,
    /// Nameplates alive at once; more allocations get `rate_limited`. In the worst case each one holds about 84 KB
    /// (a full backlog and an unfinished frame), measured on a debug build.
    pub max_plates: usize,
    /// Live nameplates one key may hold; more allocations from it get `rate_limited`.
    pub max_plates_per_key: usize,
    /// When new nameplates have four digits instead of up to three.
    pub four_digits_at: WidenAt,
    /// When new nameplates have five digits.
    pub five_digits_at: WidenAt,
    /// Admitted connections, upgraded or not. Past it `admit` refuses. One without a nameplate holds up to about 25 KB.
    pub max_connections: usize,
    /// Admitted connections per key. Past it `admit` refuses.
    pub max_connections_per_key: usize,
    /// Rooms alive at once; more listens get `rate_limited`.
    pub max_rooms: usize,
    /// Live rooms one key may hold; more listens from it get `rate_limited`.
    pub max_rooms_per_key: usize,
}

impl Default for MailboxConfig {
    fn default() -> Self {
        Self {
            plate_ttl: Duration::from_secs(10 * 60),
            rate: RateLimit::default(),
            handshake_timeout: Duration::from_secs(10),
            max_plates: 999,
            max_plates_per_key: 3,
            four_digits_at: WidenAt { live: 100, misses: 50 },
            five_digits_at: WidenAt { live: 500, misses: 500 },
            max_connections: 4096,
            max_connections_per_key: 16,
            max_rooms: 999,
            max_rooms_per_key: 3,
        }
    }
}

/// Why `admit` turned a connection away. The host answers the upgrade request with an error status.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// The server holds as many connections as it may.
    ServerFull,
    /// This key holds as many connections as it may.
    KeyFull,
}

pub(crate) struct Shared {
    pub(crate) config: MailboxConfig,
    pub(crate) plates: Mutex<plates::Plates>,
    pub(crate) limiter: Mutex<rate::Limiter>,
    pub(crate) rooms: Mutex<rooms::Rooms>,
    connections: Mutex<Connections>,
    stop: watch::Sender<bool>,
}

#[derive(Default)]
struct Connections {
    total: usize,
    per_key: HashMap<RateKey, usize>,
}

/// A place among the open connections and the start of the connection's one handshake deadline. The place goes back
/// when it is dropped.
pub struct Admission {
    shared: Arc<Shared>,
    key: RateKey,
    admitted_at: Instant,
}

impl Admission {
    pub fn key(&self) -> RateKey {
        self.key
    }

    /// When the connection must have upgraded and asked for a nameplate, or it is dropped: one deadline from
    /// `admit`, which the upgrade does not restart.
    pub fn handshake_deadline(&self) -> Instant {
        self.admitted_at + self.shared.config.handshake_timeout
    }
}

impl Drop for Admission {
    fn drop(&mut self) {
        let mut connections = locked(&self.shared.connections);
        connections.total -= 1;
        if let Some(count) = connections.per_key.get_mut(&self.key) {
            *count -= 1;
            if *count == 0 {
                connections.per_key.remove(&self.key);
            }
        }
    }
}

/// The code server. Clones share one set of nameplates, limits and counts.
#[derive(Clone)]
pub struct MailboxServer {
    shared: Arc<Shared>,
}

impl MailboxServer {
    pub fn new(config: MailboxConfig) -> Self {
        let limiter = rate::Limiter::new(config.rate);
        Self { shared: Arc::new(Shared { config, plates: Mutex::default(), limiter: Mutex::new(limiter), rooms: Mutex::default(), connections: Mutex::default(), stop: watch::channel(false).0 }) }
    }

    /// Counts a connection from `key` against the server's and the key's caps. Call it before the WebSocket upgrade,
    /// so a refused connection costs the server no handshake.
    pub fn admit(&self, key: RateKey) -> Result<Admission, Refused> {
        let mut connections = locked(&self.shared.connections);
        let config = &self.shared.config;
        if connections.total >= config.max_connections {
            return Err(Refused::ServerFull);
        }
        if connections.per_key.get(&key).copied().unwrap_or(0) >= config.max_connections_per_key {
            return Err(Refused::KeyFull);
        }
        connections.total += 1;
        *connections.per_key.entry(key).or_default() += 1;
        Ok(Admission { shared: self.shared.clone(), key, admitted_at: Instant::now() })
    }

    /// Serves one upgraded connection until it ends, then drops its nameplate and gives the admission back. The
    /// connection leaves by `handshake_deadline` unless it has asked for a nameplate.
    pub async fn run_connection<S: AsyncRead + AsyncWrite + Unpin>(&self, ws: WebSocketStream<S>, admission: Admission) {
        connection::run(ws, self.shared.clone(), admission).await;
    }

    /// What guests did since the last call, for the host to warn about a sweep.
    pub fn take_activity(&self) -> Activity {
        locked(&self.shared.plates).take_activity()
    }

    /// Ends every connection, closing each nameplate. For a stopping host: upgraded connections outlive its listener.
    pub fn shutdown(&self) {
        self.shared.stop.send_replace(true);
    }
}

/// A WebSocket server builder with the code server's frame limit: a frame past it is cut off before it is read. Use
/// it to take over an upgraded stream (`serve`) or to run the handshake itself (`accept`).
pub fn websocket_builder() -> ServerBuilder {
    ServerBuilder::new().limits(Limits::default().max_payload_len(Some(proto::MAX_FRAME)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_under_a_lock_does_not_stop_admissions_or_their_release() {
        let server = MailboxServer::new(MailboxConfig::default());
        let key = RateKey::new("203.0.113.1".parse().unwrap());
        let admission = server.admit(key).unwrap();
        let shared = server.shared.clone();
        let poisoned = std::thread::spawn(move || {
            let _held = shared.connections.lock().unwrap();
            panic!("a task died holding the connection counts");
        })
        .join();
        assert!(poisoned.is_err());
        assert!(server.shared.connections.is_poisoned());
        drop(admission);
        assert!(server.admit(key).is_ok(), "the place went back and the lock still works");
    }
}
