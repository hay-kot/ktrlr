use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep_until, timeout};
use tokio_websockets::{Message, WebSocketStream};

use crate::plates::{AllocateLimits, Claim};
use crate::proto::{ClientMsg, ErrorKind, MAX_CONTROL_FRAMES, ServerMsg};
use crate::rate::RateKey;
use crate::{Admission, Shared, locked};

/// How long a closing connection waits for the other end's close frame.
const CLOSE_GRACE: Duration = Duration::from_secs(5);
/// How long one write may take. A client that stops reading must not hold a connection and its nameplate forever.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) async fn run<S: AsyncRead + AsyncWrite + Unpin>(ws: WebSocketStream<S>, shared: Arc<Shared>, admission: Admission) {
    let connection = Connection { ws, key: admission.key(), handshake_deadline: admission.handshake_deadline(), shared, claim: None, control_frames: 0 };
    connection.run().await;
    drop(admission);
}

struct Connection<S> {
    ws: WebSocketStream<S>,
    key: RateKey,
    handshake_deadline: Instant,
    shared: Arc<Shared>,
    claim: Option<Claim>,
    /// Pings and pongs the client sent so far.
    control_frames: usize,
}

enum Next {
    Continue,
    /// Leave, telling the client why when there is an error.
    Leave(Option<ErrorKind>),
}

impl<S: AsyncRead + AsyncWrite + Unpin> Connection<S> {
    async fn run(mut self) {
        let (tx, mut rx) = mpsc::unbounded_channel::<ServerMsg>();
        let mut stop = self.shared.stop.subscribe();
        let stopped = *stop.borrow();
        let error_to_send = if stopped { None } else { self.serve(&tx, &mut rx, &mut stop).await };
        if let Some(error) = error_to_send {
            let _ = self.write(&ServerMsg::Error { error }).await;
        }
        if let Some(claim) = self.claim {
            locked(&self.shared.plates).kill(&claim, ErrorKind::Closed, false);
        }
        // A close waits for the other end and reads on meanwhile; a client past the cap gets no such time.
        if self.control_frames <= MAX_CONTROL_FRAMES {
            let _ = timeout(CLOSE_GRACE, self.ws.close()).await;
        }
    }

    /// Reads and answers until the connection leaves. The error to tell the client on the way out, if any.
    async fn serve(&mut self, tx: &mpsc::UnboundedSender<ServerMsg>, rx: &mut mpsc::UnboundedReceiver<ServerMsg>, stop: &mut tokio::sync::watch::Receiver<bool>) -> Option<ErrorKind> {
        loop {
            let wake_at = self.claim.map_or(self.handshake_deadline, |claim| claim.expires);
            let next = tokio::select! {
                frame = self.ws.next() => match frame {
                    Some(Ok(frame)) if frame.is_text() => match serde_json::from_str(frame.as_text().unwrap_or_default()) {
                        Ok(msg) => self.handle(msg, tx),
                        Err(_) => Next::Leave(None),
                    },
                    Some(Ok(frame)) if frame.is_ping() || frame.is_pong() => {
                        self.control_frames += 1;
                        if self.control_frames > MAX_CONTROL_FRAMES { Next::Leave(None) } else { Next::Continue }
                    }
                    _ => Next::Leave(None),
                },
                Some(msg) = rx.recv() => {
                    let leaves = matches!(msg, ServerMsg::Error { .. });
                    if self.write(&msg).await.is_err() || leaves { Next::Leave(None) } else { Next::Continue }
                }
                () = sleep_until(wake_at) => match self.claim {
                    Some(claim) => {
                        locked(&self.shared.plates).kill(&claim, ErrorKind::Expired, false);
                        Next::Leave(Some(ErrorKind::Expired))
                    }
                    None => Next::Leave(None),
                },
                _ = stop.changed() => Next::Leave(None),
            };
            match next {
                Next::Continue => {}
                Next::Leave(error) => return error,
            }
        }
    }

    fn handle(&mut self, msg: ClientMsg, tx: &mpsc::UnboundedSender<ServerMsg>) -> Next {
        let shared = self.shared.clone();
        let reply = |msg: ServerMsg| {
            let _ = tx.send(msg);
        };
        match (msg, self.claim) {
            (ClientMsg::Allocate, None) => {
                if !locked(&shared.limiter).allow(self.key, Instant::now()) {
                    return Next::Leave(Some(ErrorKind::RateLimited));
                }
                let claimed = locked(&shared.plates).allocate(
                    tx.clone(),
                    self.key,
                    shared.config.plate_ttl,
                    AllocateLimits { max_plates: shared.config.max_plates, max_per_owner: shared.config.max_plates_per_key },
                    Instant::now(),
                );
                self.claimed(claimed, |claim| Some(ServerMsg::Allocated { nameplate: claim.nameplate }), reply)
            }
            (ClientMsg::Open { nameplate }, None) => {
                if !locked(&shared.limiter).allow(self.key, Instant::now()) {
                    return Next::Leave(Some(ErrorKind::RateLimited));
                }
                let claimed = locked(&shared.plates).open(nameplate, tx.clone());
                self.claimed(claimed, |_| None, reply)
            }
            (ClientMsg::Add { phase, body }, Some(claim)) => {
                let Ok(bytes) = STANDARD.decode(&body) else { return Next::Leave(None) };
                match locked(&shared.plates).add(&claim, phase, body, bytes.len()) {
                    Ok(()) => Next::Continue,
                    Err(error) => Next::Leave(Some(error)),
                }
            }
            (ClientMsg::Close { .. }, Some(claim)) => {
                locked(&shared.plates).kill(&claim, ErrorKind::Closed, false);
                Next::Leave(None)
            }
            _ => Next::Leave(None),
        }
    }

    fn claimed(&mut self, claimed: Result<Claim, ErrorKind>, answer: impl FnOnce(&Claim) -> Option<ServerMsg>, reply: impl Fn(ServerMsg)) -> Next {
        match claimed {
            Ok(claim) => {
                self.claim = Some(claim);
                if let Some(msg) = answer(&claim) {
                    reply(msg);
                }
                Next::Continue
            }
            Err(error) => Next::Leave(Some(error)),
        }
    }

    /// Whether the message went out in time.
    async fn write(&mut self, msg: &ServerMsg) -> Result<(), ()> {
        let text = serde_json::to_string(msg).expect("a server message serializes");
        match timeout(WRITE_TIMEOUT, self.ws.send(Message::text(text))).await {
            Ok(Ok(())) => Ok(()),
            _ => Err(()),
        }
    }
}
