//! The byte stream under the RPC client. SSH comes later; tests use an in-memory duplex.

use std::future::Future;
use std::io;
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream};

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
