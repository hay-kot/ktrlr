//! The call stream of a link: one request at a time to the remote daemon,
//! each with a deadline, and an error that says whether the change may have
//! applied. The link thread feeds it the lines that arrive on the stream.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ktrlr_proto::{ErrorKind, Message, RpcError, request};
use serde_json::{Value, json};

use super::relay::Relay;
use crate::lock;

/// Requests 1 and 2 are the handshake and the subscription.
const FIRST_CALL_ID: u64 = 10;
const GATE_POLL: Duration = Duration::from_millis(5);

enum Answer {
    Reply(Result<Value, RpcError>),
    /// The link ended while the call waited.
    Dropped,
}

pub(crate) struct Conn {
    machine: String,
    relay: Relay,
    /// Calls to one machine go one at a time: the remote answers a connection in order.
    gate: Mutex<()>,
    pending: Mutex<Option<(u64, Sender<Answer>)>>,
    next_id: AtomicU64,
    closed: AtomicBool,
}

/// How long a call may take, and what a failure tells the caller.
#[derive(Clone, Copy)]
pub(crate) struct Deadline<'a> {
    /// The whole call, from taking its turn on the stream to the reply.
    pub within: Duration,
    /// Writing the request line to the transport.
    pub write_line: Duration,
    /// The call changes something: a failure after the send cannot promise nothing changed.
    pub changes: bool,
    /// The idempotency key of a call that changes something. The error of a call that may have applied names it, so the caller can retry with it.
    pub op_id: Option<&'a str>,
}

/// The error of a call that was sent and not answered. A read says only that. A write cannot promise it changed nothing.
fn unanswered(what: String, deadline: Deadline) -> RpcError {
    match (deadline.changes, deadline.op_id) {
        (false, _) => RpcError::new(ErrorKind::Unavailable, what),
        (true, None) => RpcError::new(ErrorKind::Unavailable, format!("{what}; the change may have applied")),
        (true, Some(op_id)) => RpcError::new(ErrorKind::Unavailable, format!("{what}; the change may have applied. Retrying with the same op_id is safe"))
            .hint(format!("repeat the call with op_id {op_id}"))
            .detail(json!({ "op_id": op_id, "may_have_applied": true })),
    }
}

impl Conn {
    pub(super) fn new(machine: &str, relay: Relay) -> Arc<Conn> {
        Arc::new(Conn { machine: machine.to_owned(), relay, gate: Mutex::new(()), pending: Mutex::new(None), next_id: AtomicU64::new(FIRST_CALL_ID), closed: AtomicBool::new(false) })
    }

    /// Hands a line of the call stream to the call that waits for it. Noise and late replies are dropped.
    pub(super) fn deliver(&self, line: &str) {
        let Ok(Message::Response { id, result }) = Message::parse(line) else { return };
        let mut pending = lock(&self.pending);
        if pending.as_ref().is_some_and(|(wanted, _)| json!(wanted) == id) {
            let (_, tx) = pending.take().expect("a pending call was just matched");
            let _ = tx.send(Answer::Reply(result));
        }
    }

    /// Fails the call that waits, and every later one.
    pub(super) fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Some((_, tx)) = lock(&self.pending).take() {
            let _ = tx.send(Answer::Dropped);
        }
    }

    fn unreachable(&self) -> RpcError {
        RpcError::new(ErrorKind::Unavailable, format!("{} is offline; nothing changed", self.machine)).hint(format!("ktrl machine connect {} retries now", self.machine))
    }

    /// Sends `method` and waits for its reply. The remote's own error comes back as it is.
    /// Every other failure is `unavailable` and says whether the change may have applied.
    pub(crate) fn call(&self, method: &str, params: Value, deadline: Deadline) -> Result<Value, RpcError> {
        let until = Instant::now() + deadline.within;
        let _turn = loop {
            if self.closed.load(Ordering::SeqCst) {
                return Err(self.unreachable());
            }
            if let Ok(turn) = self.gate.try_lock() {
                break turn;
            }
            if Instant::now() >= until {
                return Err(RpcError::new(ErrorKind::Unavailable, format!("{} is busy with an earlier call; nothing changed", self.machine)));
            }
            std::thread::sleep(GATE_POLL);
        };
        if self.closed.load(Ordering::SeqCst) {
            return Err(self.unreachable());
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = channel();
        *lock(&self.pending) = Some((id, tx));
        if let Err(e) = self.relay.send(&request(json!(id), method, params), deadline.write_line) {
            lock(&self.pending).take();
            tracing::debug!(machine = %self.machine, error = %e, "cannot send a call");
            return Err(self.unreachable());
        }
        match rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(Answer::Reply(result)) => result.map(|mut reply| {
                super::qualify::from_remote(&mut reply);
                reply
            }),
            Ok(Answer::Dropped) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(unanswered(format!("the link to {} dropped during the call", self.machine), deadline)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                lock(&self.pending).take();
                Err(unanswered(format!("{} did not answer in {} s", self.machine, deadline.within.as_secs_f32()), deadline))
            }
        }
    }
}
