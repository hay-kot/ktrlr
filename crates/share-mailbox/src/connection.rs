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
use crate::proto::{ClientMsg, ErrorKind, MAX_CONTROL_FRAMES, RefuseWhy, ServerMsg};
use crate::rate::RateKey;
use crate::rooms::{self, KnockClaim, KnockRefusal, ListenClaim, RoomLimits};
use crate::{Admission, Shared, locked};

/// How long a closing connection waits for the other end's close frame.
const CLOSE_GRACE: Duration = Duration::from_secs(5);
/// How long one write may take. A client that stops reading must not hold a connection and its nameplate forever.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long `MAX_CONTROL_FRAMES` pings and pongs last before the count starts again. A room listener lives for hours
/// behind a proxy that pings, so a count for its whole life would drop it every few minutes.
const CONTROL_WINDOW: Duration = Duration::from_secs(10 * 60);

pub(crate) async fn run<S: AsyncRead + AsyncWrite + Unpin>(ws: WebSocketStream<S>, shared: Arc<Shared>, admission: Admission) {
    let connection =
        Connection { ws, key: admission.key(), handshake_deadline: admission.handshake_deadline(), shared, claim: None, room: None, control_frames: 0, control_window_start: Instant::now() };
    connection.run().await;
    drop(admission);
}

struct Connection<S> {
    ws: WebSocketStream<S>,
    key: RateKey,
    handshake_deadline: Instant,
    shared: Arc<Shared>,
    claim: Option<Claim>,
    room: Option<RoomRole>,
    /// Pings and pongs the client sent so far.
    control_frames: usize,
    control_window_start: Instant,
}

/// What a connection does in a room. A connection holds a nameplate or a room role, never both.
#[derive(Clone)]
enum RoomRole {
    Listener(ListenClaim),
    Knocker(KnockClaim),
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
            locked(&self.shared.plates).kill(&claim, ErrorKind::Closed);
        }
        match &self.room {
            Some(RoomRole::Listener(claim)) => locked(&self.shared.rooms).listener_gone(claim, Instant::now()),
            Some(RoomRole::Knocker(claim)) => locked(&self.shared.rooms).knock_gone(claim),
            None => {}
        }
        // A close waits for the other end and reads on meanwhile; a client past the cap gets no such time.
        if self.control_frames <= MAX_CONTROL_FRAMES {
            let _ = timeout(CLOSE_GRACE, self.ws.close()).await;
        }
    }

    /// Reads and answers until the connection leaves. The error to tell the client on the way out, if any.
    async fn serve(&mut self, tx: &mpsc::UnboundedSender<ServerMsg>, rx: &mut mpsc::UnboundedReceiver<ServerMsg>, stop: &mut tokio::sync::watch::Receiver<bool>) -> Option<ErrorKind> {
        loop {
            let wake_at = match (&self.room, self.claim) {
                (Some(RoomRole::Listener(claim)), _) => claim.expires,
                (Some(RoomRole::Knocker(claim)), _) => claim.deadline,
                (None, Some(claim)) => claim.expires,
                (None, None) => self.handshake_deadline,
            };
            let next = tokio::select! {
                frame = self.ws.next() => match frame {
                    Some(Ok(frame)) if frame.is_text() => match serde_json::from_str(frame.as_text().unwrap_or_default()) {
                        Ok(msg) => self.handle(msg, tx),
                        Err(_) => Next::Leave(None),
                    },
                    Some(Ok(frame)) if frame.is_ping() || frame.is_pong() => {
                        let now = Instant::now();
                        if now.saturating_duration_since(self.control_window_start) >= CONTROL_WINDOW {
                            self.control_frames = 0;
                            self.control_window_start = now;
                        }
                        self.control_frames += 1;
                        if self.control_frames > MAX_CONTROL_FRAMES { Next::Leave(None) } else { Next::Continue }
                    }
                    _ => Next::Leave(None),
                },
                Some(msg) = rx.recv() => {
                    let leaves = matches!(msg, ServerMsg::Error { .. } | ServerMsg::Met { .. } | ServerMsg::Refused { .. });
                    if self.write(&msg).await.is_err() || leaves { Next::Leave(None) } else { Next::Continue }
                }
                () = sleep_until(wake_at) => match (&self.room, self.claim) {
                    (Some(RoomRole::Listener(claim)), _) => {
                        locked(&self.shared.rooms).expire(claim);
                        Next::Leave(Some(ErrorKind::Expired))
                    }
                    (Some(RoomRole::Knocker(_)), _) => Next::Leave(Some(ErrorKind::NoListener)),
                    (None, Some(claim)) => {
                        locked(&self.shared.plates).kill(&claim, ErrorKind::Expired);
                        Next::Leave(Some(ErrorKind::Expired))
                    }
                    (None, None) => Next::Leave(None),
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
        let role = self.room.clone();
        match (msg, self.claim, role) {
            (ClientMsg::Allocate, None, None) => {
                let now = Instant::now();
                // A host answering a knock already made the knocker pay: the knock's credit is that host's token.
                let answers_knock = locked(&shared.rooms).take_host_credit(self.key, now);
                if !answers_knock && !locked(&shared.limiter).allow(self.key, now) {
                    return Next::Leave(Some(ErrorKind::RateLimited));
                }
                let claimed = locked(&shared.plates).allocate(
                    tx.clone(),
                    self.key,
                    shared.config.plate_ttl,
                    AllocateLimits {
                        max_plates: shared.config.max_plates,
                        max_per_owner: shared.config.max_plates_per_key,
                        four_digits_at: shared.config.four_digits_at,
                        five_digits_at: shared.config.five_digits_at,
                    },
                    Instant::now(),
                );
                self.claimed(claimed, |claim| Some(ServerMsg::Allocated { nameplate: claim.nameplate }), reply)
            }
            (ClientMsg::Open { nameplate }, None, None) => {
                if !locked(&shared.limiter).allow(self.key, Instant::now()) {
                    return Next::Leave(Some(ErrorKind::RateLimited));
                }
                let claimed = locked(&shared.plates).open(nameplate, tx.clone(), Instant::now());
                self.claimed(claimed, |_| None, reply)
            }
            (ClientMsg::Add { phase, body }, Some(claim), None) => {
                let Ok(bytes) = STANDARD.decode(&body) else { return Next::Leave(None) };
                match locked(&shared.plates).add(&claim, phase, body, bytes.len()) {
                    Ok(()) => Next::Continue,
                    Err(error) => Next::Leave(Some(error)),
                }
            }
            (ClientMsg::Close { mood }, Some(claim), None) => {
                locked(&shared.plates).close(&claim, mood);
                Next::Leave(None)
            }
            (ClientMsg::Listen { room, token, ttl_s }, None, None) => {
                if !rooms::is_room_id(&room) {
                    return Next::Leave(None);
                }
                let now = Instant::now();
                if !locked(&shared.limiter).allow(self.key, now) {
                    return Next::Leave(Some(ErrorKind::RateLimited));
                }
                let limits = RoomLimits { max_rooms: shared.config.max_rooms, max_per_owner: shared.config.max_rooms_per_key };
                match locked(&shared.rooms).listen(&room, token.as_deref(), ttl_s, tx.clone(), self.key, limits, now) {
                    Ok((claim, token)) => {
                        self.room = Some(RoomRole::Listener(claim));
                        reply(ServerMsg::Listening { token });
                        Next::Continue
                    }
                    Err(error) => Next::Leave(Some(error)),
                }
            }
            (ClientMsg::Knock { room }, None, None) => {
                if !rooms::is_room_id(&room) {
                    return Next::Leave(None);
                }
                let now = Instant::now();
                if !locked(&shared.limiter).allow(self.key, now) {
                    return Next::Leave(Some(ErrorKind::RateLimited));
                }
                match locked(&shared.rooms).knock(&room, tx.clone(), now) {
                    Ok(claim) => {
                        self.room = Some(RoomRole::Knocker(claim));
                        Next::Continue
                    }
                    Err(KnockRefusal::NoListener) => Next::Leave(Some(ErrorKind::NoListener)),
                    Err(KnockRefusal::Busy) => {
                        reply(ServerMsg::Refused { why: RefuseWhy::Busy });
                        Next::Continue
                    }
                }
            }
            (ClientMsg::Close { .. }, None, Some(RoomRole::Listener(claim))) => {
                locked(&shared.rooms).release(&claim);
                Next::Leave(None)
            }
            // Meet and Refuse answer a knock that the room's gap and the knocker's bucket already limited.
            (ClientMsg::Meet { visit, nameplate }, None, Some(RoomRole::Listener(claim))) => {
                locked(&shared.rooms).meet(&claim, visit, nameplate);
                Next::Continue
            }
            (ClientMsg::Refuse { visit, why }, None, Some(RoomRole::Listener(claim))) => {
                locked(&shared.rooms).refuse(&claim, visit, why);
                Next::Continue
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
