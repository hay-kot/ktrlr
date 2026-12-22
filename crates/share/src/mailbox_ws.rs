//! The code server over WebSocket: one connection per side, JSON text frames (`mailbox::proto`).

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::{ClientConfig, RootCertStore, crypto::aws_lc_rs};
use tokio_websockets::{ClientBuilder, Connector, Limits, MaybeTlsStream, Message, WebSocketStream};

use crate::mailbox::proto::{ClientMsg, MAX_CONTROL_FRAMES, MAX_FRAME, ServerMsg};
use crate::mailbox::{Envelope, Mailbox, MailboxChannel, MailboxError, Mood, Nameplate, Phase};

/// Connecting and the server's first answer, for `allocate` and `open`.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// The close handshake. The nameplate is gone on the server either way.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// A code server reached at a `ws://` or `wss://` URL. Each `allocate` and `open` makes its own connection and
/// gives up after 15 seconds. `recv` has no timeout of its own: waiting for the other side is the caller's deadline, as
/// `pairing::host` and `pairing::guest` set.
#[derive(Clone, Debug)]
pub struct WsMailbox {
    url: String,
}

pub struct WsChannel {
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    /// The first server error: the server closes after it, so every later `recv` repeats it.
    failed: Option<MailboxError>,
    /// Frames without a message the server sent so far, capped as the server caps ours.
    control_frames: usize,
}

impl WsMailbox {
    pub fn new(url: impl Into<String>) -> Self {
        Self { url: url.into() }
    }

    async fn connect(&self) -> Result<WsChannel, MailboxError> {
        let builder = ClientBuilder::new().limits(Limits::default().max_payload_len(Some(MAX_FRAME))).uri(&self.url).map_err(|e| MailboxError::Unreachable(format!("bad code server URL: {e}")))?;
        let tls = self.url.starts_with("wss://").then(tls_connector).transpose()?;
        let builder = match &tls {
            Some(connector) => builder.connector(connector),
            None => builder,
        };
        let (ws, _) = builder.connect().await.map_err(refused)?;
        Ok(WsChannel { ws, failed: None, control_frames: 0 })
    }
}

/// An explicit aws-lc-rs provider: with another provider compiled in somewhere, rustls cannot pick a default.
fn tls_connector() -> Result<Connector, MailboxError> {
    let roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let config =
        ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider())).with_safe_default_protocol_versions().map_err(unreachable)?.with_root_certificates(roots).with_no_client_auth();
    Ok(Connector::Rustls(TlsConnector::from(Arc::new(config))))
}

async fn within<T>(limit: Duration, work: impl Future<Output = Result<T, MailboxError>>) -> Result<T, MailboxError> {
    timeout(limit, work).await.unwrap_or_else(|_| Err(MailboxError::Unreachable("the code server did not answer".into())))
}

/// A handshake that failed. The code server answers 429 before the upgrade when this address holds as many connections as
/// it may, and 503 when it is full: those say "busy", not "down".
fn refused(error: tokio_websockets::Error) -> MailboxError {
    use tokio_websockets::upgrade::Error::DidNotSwitchProtocols;
    match error {
        tokio_websockets::Error::Upgrade(DidNotSwitchProtocols(429)) => MailboxError::RateLimited,
        tokio_websockets::Error::Upgrade(DidNotSwitchProtocols(503)) => MailboxError::Unreachable("the code server is full, try again in a minute".into()),
        other => unreachable(other),
    }
}

fn unreachable(error: impl std::fmt::Display) -> MailboxError {
    MailboxError::Unreachable(error.to_string())
}

impl Mailbox for WsMailbox {
    type Channel = WsChannel;

    async fn allocate(&self) -> Result<(Nameplate, WsChannel), MailboxError> {
        within(REQUEST_TIMEOUT, async {
            let mut channel = self.connect().await?;
            channel.write(&ClientMsg::Allocate).await?;
            match channel.read().await? {
                ServerMsg::Allocated { nameplate } => Ok((nameplate, channel)),
                other => Err(unexpected(&other)),
            }
        })
        .await
    }

    async fn open(&self, nameplate: Nameplate) -> Result<WsChannel, MailboxError> {
        within(REQUEST_TIMEOUT, async {
            let mut channel = self.connect().await?;
            channel.write(&ClientMsg::Open { nameplate }).await?;
            match channel.read().await? {
                ServerMsg::Opened => Ok(channel),
                other => Err(unexpected(&other)),
            }
        })
        .await
    }
}

fn unexpected(msg: &ServerMsg) -> MailboxError {
    MailboxError::Unreachable(format!("the code server sent an unexpected message: {msg:?}"))
}

impl WsChannel {
    async fn write(&mut self, msg: &ClientMsg) -> Result<(), MailboxError> {
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        let text = serde_json::to_string(msg).map_err(unreachable)?;
        self.ws.send(Message::text(text)).await.map_err(|_| MailboxError::Closed)
    }

    /// The next server message. The first error is kept, and a closed connection reads as `Closed`.
    async fn read(&mut self) -> Result<ServerMsg, MailboxError> {
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        let result = loop {
            match self.ws.next().await {
                None => break Err(MailboxError::Closed),
                Some(Err(error)) => break Err(unreachable(error)),
                Some(Ok(frame)) if frame.is_close() => break Err(MailboxError::Closed),
                Some(Ok(frame)) => {
                    let Some(text) = frame.as_text() else {
                        self.control_frames += 1;
                        if self.control_frames > MAX_CONTROL_FRAMES {
                            break Err(unreachable("the code server sent too many frames without a message"));
                        }
                        continue;
                    };
                    match serde_json::from_str(text) {
                        Ok(ServerMsg::Error { error }) => break Err(error.into()),
                        Ok(msg) => return Ok(msg),
                        Err(error) => break Err(unreachable(format!("the code server sent a message we cannot read: {error}"))),
                    }
                }
            }
        };
        if let Err(error) = &result {
            self.failed = Some(error.clone());
        }
        result
    }
}

impl MailboxChannel for WsChannel {
    async fn send(&mut self, phase: Phase, body: Vec<u8>) -> Result<(), MailboxError> {
        self.write(&ClientMsg::Add { phase, body: STANDARD.encode(body) }).await
    }

    async fn recv(&mut self) -> Result<Envelope, MailboxError> {
        match self.read().await? {
            ServerMsg::Message { side, phase, body } => {
                let body = STANDARD.decode(body).map_err(|_| unreachable("the code server sent a body that is not base64"))?;
                Ok(Envelope { side, phase, body })
            }
            other => Err(unexpected(&other)),
        }
    }

    /// Waits for the server to close its end, which it does after it forgets the nameplate.
    async fn close(mut self, mood: Mood) -> Result<(), MailboxError> {
        let _ = timeout(CLOSE_TIMEOUT, async {
            if self.failed.is_none() {
                let _ = self.write(&ClientMsg::Close { mood }).await;
            }
            let _ = self.ws.close().await;
        })
        .await;
        Ok(())
    }
}
