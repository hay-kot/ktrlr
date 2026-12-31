//! One share connection: a single bi-directional QUIC stream of length-prefixed JSON frames.

use std::time::Duration;

use iroh::EndpointId;
use iroh::endpoint::{Connection, RecvStream, SendStream, VarInt};
use serde::Serialize;
use serde::de::DeserializeOwned;

/// The largest frame either side sends or reads. A bigger length ends the read side for good: it is a broken or hostile
/// peer, and the bytes after it are no longer frames.
pub const MAX_FRAME: u32 = 1 << 20;

/// The stop code a reader sends when a frame is over the limit.
const FRAME_TOO_LARGE: u32 = 413;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    #[error("couldn't open the share endpoint: {0}")]
    Bind(String),
    #[error("couldn't connect: {0}")]
    Connect(String),
    /// Holds what QUIC says about the close. A peer writes part of it, so the message leaves it out: only `{:?}` shows it, escaped.
    #[error("the connection closed")]
    Closed(String),
    #[error("a frame of {0} bytes is over the limit")]
    FrameTooLarge(u32),
    #[error("a frame did not decode: {0}")]
    Decode(String),
}

impl LinkError {
    /// The error of a stream says only "connection lost"; the reason is in its sources.
    fn closed(error: impl std::error::Error) -> LinkError {
        let mut why = error.to_string();
        let mut source = error.source();
        while let Some(cause) = source {
            why.push_str(": ");
            why.push_str(&cause.to_string());
            source = cause.source();
        }
        LinkError::Closed(why)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PathInfo {
    /// False when the bytes go through the relay.
    pub direct: bool,
    pub rtt: Duration,
}

pub struct Link {
    conn: Connection,
    writer: LinkWriter,
    reader: LinkReader,
}

pub struct LinkWriter {
    send: SendStream,
}

pub struct LinkReader {
    recv: RecvStream,
    /// Set once a frame was over the limit: the stream is out of step and every later read fails.
    ended: bool,
    /// The largest frame this side reads.
    max: u32,
}

impl Link {
    /// The dialing side opens the stream. QUIC shows a stream to the peer only once data flows, so the dialer's first
    /// frame (the guest's hello) is what lets `accepted` return.
    pub(crate) async fn dialed(conn: Connection) -> Result<Link, LinkError> {
        let (send, recv) = conn.open_bi().await.map_err(LinkError::closed)?;
        Ok(Link { conn, writer: LinkWriter { send }, reader: LinkReader { recv, ended: false, max: MAX_FRAME } })
    }

    pub(crate) async fn accepted(conn: Connection) -> Result<Link, LinkError> {
        let (send, recv) = conn.accept_bi().await.map_err(LinkError::closed)?;
        Ok(Link { conn, writer: LinkWriter { send }, reader: LinkReader { recv, ended: false, max: MAX_FRAME } })
    }

    #[cfg(test)]
    pub(crate) fn connection(&self) -> &Connection {
        &self.conn
    }

    /// Reads no frame over `max` bytes from here on, in this link and in the reader `split` gives. `MAX_FRAME` stays the most.
    pub fn limit_reads(&mut self, max: u32) {
        self.reader.max = max.min(MAX_FRAME);
    }

    pub fn peer(&self) -> EndpointId {
        self.conn.remote_id()
    }

    /// The path the connection uses now; none before one is chosen.
    pub fn path(&self) -> Option<PathInfo> {
        self.conn.paths().into_iter().find(|p| p.is_selected()).map(|p| PathInfo { direct: p.is_ip(), rtt: p.rtt() })
    }

    pub async fn send<M: Serialize>(&mut self, msg: &M) -> Result<(), LinkError> {
        self.writer.send(msg).await
    }

    pub async fn recv<M: DeserializeOwned>(&mut self) -> Result<M, LinkError> {
        self.reader.recv().await
    }

    /// Closes the whole connection at once; the peer's reads fail with `Closed`.
    pub fn close(&self, reason: &str) {
        self.conn.close(VarInt::from_u32(0), reason.as_bytes());
    }

    /// The halves for a reader task and a writer task. The connection stays open until `close` is called on the handle
    /// or every half and the handle are dropped.
    pub fn split(self) -> (LinkHandle, LinkWriter, LinkReader) {
        (LinkHandle { conn: self.conn }, self.writer, self.reader)
    }
}

/// Closes a split link and reads its path.
#[derive(Clone)]
pub struct LinkHandle {
    conn: Connection,
}

impl LinkHandle {
    pub fn close(&self, reason: &str) {
        self.conn.close(VarInt::from_u32(0), reason.as_bytes());
    }

    pub fn path(&self) -> Option<PathInfo> {
        self.conn.paths().into_iter().find(|p| p.is_selected()).map(|p| PathInfo { direct: p.is_ip(), rtt: p.rtt() })
    }

    pub async fn closed(&self) {
        self.conn.closed().await;
    }
}

impl LinkWriter {
    pub async fn send<M: Serialize>(&mut self, msg: &M) -> Result<(), LinkError> {
        let body = serde_json::to_vec(msg).expect("a wire message serializes");
        let len = u32::try_from(body.len()).ok().filter(|len| *len <= MAX_FRAME).ok_or(LinkError::FrameTooLarge(body.len() as u32))?;
        let mut frame = Vec::with_capacity(4 + body.len());
        frame.extend_from_slice(&len.to_be_bytes());
        frame.extend_from_slice(&body);
        self.send.write_all(&frame).await.map_err(LinkError::closed)
    }

    /// Sends raw bytes as one frame, past the size check, so a test can play a hostile peer.
    #[cfg(any(test, feature = "test-utils"))]
    pub async fn send_raw_frame(&mut self, len: u32, body: &[u8]) -> Result<(), LinkError> {
        self.send.write_all(&len.to_be_bytes()).await.map_err(LinkError::closed)?;
        self.send.write_all(body).await.map_err(LinkError::closed)
    }
}

impl LinkReader {
    pub async fn recv<M: DeserializeOwned>(&mut self) -> Result<M, LinkError> {
        let body = self.recv_bytes().await?;
        serde_json::from_slice(&body).map_err(|e| LinkError::Decode(e.to_string()))
    }

    /// The next frame's JSON, not decoded. Decoded it can take much more memory, so a caller that reads ahead holds the bytes.
    pub async fn recv_bytes(&mut self) -> Result<Vec<u8>, LinkError> {
        if self.ended {
            return Err(LinkError::Closed("an earlier frame was over the limit".into()));
        }
        let mut len = [0u8; 4];
        self.recv.read_exact(&mut len).await.map_err(LinkError::closed)?;
        let len = u32::from_be_bytes(len);
        if len > self.max {
            self.ended = true;
            let _ = self.recv.stop(VarInt::from_u32(FRAME_TOO_LARGE));
            return Err(LinkError::FrameTooLarge(len));
        }
        let mut body = vec![0u8; len as usize];
        self.recv.read_exact(&mut body).await.map_err(LinkError::closed)?;
        Ok(body)
    }
}

#[cfg(any(test, feature = "test-utils"))]
impl Link {
    pub async fn send_raw_frame(&mut self, len: u32, body: &[u8]) -> Result<(), LinkError> {
        self.writer.send_raw_frame(len, body).await
    }
}
