//! The byte stream under the RPC client. SSH comes later; tests use an in-memory duplex.

use std::future::Future;
use std::io;
use std::pin::Pin;
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream};
use tokio::net::TcpStream;

pub type BoxRead = Box<dyn AsyncRead + Send + Unpin>;
pub type BoxWrite = Box<dyn AsyncWrite + Send + Unpin>;

/// The two halves of an open connection.
pub struct Link {
    pub read: BoxRead,
    pub write: BoxWrite,
}

pub trait Transport: Send {
    fn open(self) -> impl Future<Output = io::Result<Link>> + Send;
}

/// The client end of an in-memory pipe. `pair` gives the other end to a scripted daemon.
pub struct DuplexTransport {
    stream: DuplexStream,
}

impl DuplexTransport {
    pub fn pair() -> (DuplexTransport, DuplexStream) {
        let (client, daemon) = tokio::io::duplex(64 * 1024);
        (DuplexTransport { stream: client }, daemon)
    }
}

impl Transport for DuplexTransport {
    async fn open(self) -> io::Result<Link> {
        let (read, write) = tokio::io::split(self.stream);
        Ok(Link { read: Box::new(read), write: Box::new(write) })
    }
}

/// Opens a fresh [`Link`] each time the hub (re)connects. The ssh transport and the poke TCP link are two of these.
pub trait LinkFactory: Send + Sync + 'static {
    fn open(&self) -> Pin<Box<dyn Future<Output = io::Result<Link>> + Send + '_>>;

    /// The key exchange of the live connection and whether it is post-quantum, for the Connected link state. None: use the hub's options.
    fn negotiated(&self) -> Option<(String, bool)> {
        None
    }

    /// A link of this factory looked open and stopped answering: a probe or the heartbeat timed out. A factory that keeps a
    /// connection under its links gives it up here, so the next `open` does not wait on a dead one. A link the other side
    /// closed does not come here: what lies under it still works.
    fn unresponsive(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async {})
    }
}

/// A factory over any closure that makes a [`Transport`] per connection.
pub struct TransportLinks<F>(pub F);

impl<F, T> LinkFactory for TransportLinks<F>
where
    F: Fn() -> T + Send + Sync + 'static,
    T: Transport + 'static,
{
    fn open(&self) -> Pin<Box<dyn Future<Output = io::Result<Link>> + Send + '_>> {
        Box::pin((self.0)().open())
    }
}

/// The blocking byte stream of a herdr-core terminal channel, plus what closes it from outside.
pub struct CoreStream {
    pub reader: Box<dyn io::Read + Send>,
    pub writer: Box<dyn io::Write + Send>,
    /// Ends the stream so a reader blocked on it returns.
    pub shutdown: Box<dyn FnOnce() + Send>,
    /// Why the channel ended early (the hub's stderr and exit status), asked for when the handshake fails. Blocking.
    pub explain: Option<Box<dyn FnOnce() -> String + Send>>,
}

/// Opens the terminal channel to the hub's core. Blocking: the hub calls it on a blocking thread.
pub trait CoreStreams: Send + Sync + 'static {
    fn open(&self) -> io::Result<CoreStream>;
}

/// A plain TCP connection to `host:port`: the daemon link of the poke build, until ssh replaces it.
pub struct TcpTransport {
    addr: String,
}

impl TcpTransport {
    pub fn new(addr: impl Into<String>) -> TcpTransport {
        TcpTransport { addr: addr.into() }
    }
}

impl Transport for TcpTransport {
    async fn open(self) -> io::Result<Link> {
        let (read, write) = TcpStream::connect(&self.addr).await?.into_split();
        Ok(Link { read: Box::new(read), write: Box::new(write) })
    }
}
