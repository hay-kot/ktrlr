//! A connection that carries calls, the call stream of a link or the one for ends (`ends`): one request at a time to the remote daemon,
//! each with a deadline, and an error that says whether the change may have
//! applied. The thread that opened it feeds it the lines that arrive on the stream.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ktrlr_proto::surface::{Missing, Surface};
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
    /// The calls that wait for their turn.
    waiting: Mutex<Vec<Waiting>>,
    next_id: AtomicU64,
    closed: AtomicBool,
    /// Whether a call with no answer closes the stream (`closing_on_silence`).
    closes_on_silence: bool,
    /// What the machine accepts, from its hello; None from a daemon that predates surfaces, whose calls go unchecked.
    surface: Option<Arc<Surface>>,
    /// The machine's ktrl version, for the error of a call its surface lacks.
    version: String,
}

struct Waiting {
    ticket: u64,
    method: String,
    params: Value,
    /// An end that this call would undo went ahead of it.
    overtaken: bool,
}

/// A call's place among those that wait, until it is dropped.
struct Place<'a> {
    waiting: &'a Mutex<Vec<Waiting>>,
    ticket: u64,
}

impl Place<'_> {
    fn overtaken(&self) -> bool {
        lock(self.waiting).iter().any(|call| call.ticket == self.ticket && call.overtaken)
    }

    /// Leaves in the same step as it looks: an end that comes later finds a call that goes out, as on the machine itself.
    fn leave_overtaken(self) -> bool {
        let mut waiting = lock(self.waiting);
        waiting.iter().position(|call| call.ticket == self.ticket).is_some_and(|at| waiting.remove(at).overtaken)
    }
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        lock(self.waiting).retain(|call| call.ticket != self.ticket);
    }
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
    pub(super) fn new(machine: &str, relay: Relay, surface: Option<Arc<Surface>>, version: String) -> Arc<Conn> {
        Arc::new(Conn::on(machine, relay, surface, version))
    }

    /// A stream with no heartbeat beside it. It can die without a word, so a call with no answer closes it.
    pub(super) fn closing_on_silence(machine: &str, relay: Relay, surface: Option<Arc<Surface>>, version: String) -> Arc<Conn> {
        Arc::new(Conn { closes_on_silence: true, ..Conn::on(machine, relay, surface, version) })
    }

    fn on(machine: &str, relay: Relay, surface: Option<Arc<Surface>>, version: String) -> Conn {
        Conn {
            machine: machine.to_owned(),
            relay,
            gate: Mutex::new(()),
            pending: Mutex::new(None),
            waiting: Mutex::default(),
            next_id: AtomicU64::new(FIRST_CALL_ID),
            closed: AtomicBool::new(false),
            closes_on_silence: false,
            surface,
            version,
        }
    }

    pub(super) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Whether the machine is known to take `field` in `method`. False for a daemon that predates surfaces: it drops a field it does not know.
    pub(crate) fn takes(&self, method: &str, field: &str) -> bool {
        takes(self.surface.as_deref(), method, field)
    }

    /// Refuses a call the machine's surface lacks, before it is sent: an older daemon refuses an op it does not know,
    /// but its parser drops an input field it does not know without a word, and the call would run without it.
    fn supports(&self, method: &str, params: &Value) -> Result<(), RpcError> {
        let Some(missing) = self.surface.as_ref().and_then(|surface| surface.missing(method, params)) else { return Ok(()) };
        let (machine, version) = (&self.machine, &self.version);
        let (message, field) = match &missing {
            Missing::Op => (format!("{machine} runs ktrl {version}, which has no {method}; nothing was sent"), None),
            Missing::Field(field) => (format!("{machine} runs ktrl {version}, whose {method} has no {field}; nothing was sent"), Some(field.as_str())),
        };
        let own = env!("CARGO_PKG_VERSION");
        let hint = match ktrlr_proto::version::order(version, own) {
            Some(std::cmp::Ordering::Less) => format!("ktrl machine update {machine} brings it to {own}"),
            _ => format!("{machine}'s ktrl is a build without it; leave the field out or run this ktrl there"),
        };
        Err(RpcError::new(ErrorKind::Unsupported, message).hint(hint).detail(json!({ "machine": machine, "version": version, "op": method, "field": field })))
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

    fn busy(&self) -> RpcError {
        RpcError::new(ErrorKind::Unavailable, format!("{} is busy with an earlier call; nothing changed", self.machine))
    }

    /// Not `unavailable`: a client that repeats the call by itself would undo the end.
    fn overtaken(&self) -> RpcError {
        RpcError::new(ErrorKind::Conflict, format!("this waited for an earlier call to {}, and a stop, close or delete was sent ahead of it; nothing changed", self.machine))
    }

    fn wait_for_turn(&self, method: &str, params: &Value) -> Place<'_> {
        let ticket = self.next_id.fetch_add(1, Ordering::SeqCst);
        lock(&self.waiting).push(Waiting { ticket, method: method.to_owned(), params: params.clone(), overtaken: false });
        tracing::debug!(machine = %self.machine, method, "a call waits for its turn");
        Place { waiting: &self.waiting, ticket }
    }

    /// Fails the calls that wait here and that `end` ends. The end goes out over another connection, so they would reach the machine after it
    /// and undo it: a message would start the turn again, an open the session.
    pub(super) fn go_ahead(&self, end: &str, params: &Value, names: &[String]) {
        for call in lock(&self.waiting).iter_mut() {
            call.overtaken |= super::ends::undoes(&call.method, &call.params, end, params, names);
        }
    }

    /// Sends `method` and waits for its reply. The remote's own error comes back as it is.
    /// Every other failure is `unavailable` and says whether the change may have applied.
    pub(crate) fn call(&self, method: &str, params: Value, deadline: Deadline) -> Result<Value, RpcError> {
        self.call_while_open(method, params, deadline).unwrap_or_else(|| Err(self.unreachable()))
    }

    /// As `call`, but None when the stream was closed before the call went out, so that it can go another way.
    pub(super) fn call_while_open(&self, method: &str, params: Value, deadline: Deadline) -> Option<Result<Value, RpcError>> {
        self.send_and_wait(method, params, deadline).transpose()
    }

    fn send_and_wait(&self, method: &str, mut params: Value, deadline: Deadline) -> Result<Option<Value>, RpcError> {
        if let Some(surface) = &self.surface {
            super::older_agents::address(surface, method, &mut params);
        }
        self.supports(method, &params)?;
        let until = Instant::now() + deadline.within;
        let mut place: Option<Place> = None;
        let _turn = loop {
            if self.is_closed() {
                return Ok(None);
            }
            if let Ok(turn) = self.gate.try_lock() {
                break turn;
            }
            if Instant::now() >= until {
                return Err(self.busy());
            }
            match &place {
                None => place = Some(self.wait_for_turn(method, &params)),
                Some(place) if place.overtaken() => return Err(self.overtaken()),
                Some(_) => {}
            }
            std::thread::sleep(GATE_POLL);
        };
        if place.is_some_and(Place::leave_overtaken) {
            return Err(self.overtaken());
        }
        if self.is_closed() {
            return Ok(None);
        }
        // Sent now, it would have no time for its answer, and the silence would say nothing about the machine.
        if Instant::now() >= until {
            return Err(self.busy());
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = channel();
        *lock(&self.pending) = Some((id, tx));
        if let Err(e) = self.relay.send(&request(json!(id), method, params), deadline.write_line) {
            lock(&self.pending).take();
            tracing::debug!(machine = %self.machine, error = %e, "cannot send a call");
            if self.closes_on_silence {
                self.close();
            }
            return Ok(None);
        }
        match rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
            Ok(Answer::Reply(result)) => result.map(|mut reply| {
                super::qualify::from_remote(&mut reply);
                Some(reply)
            }),
            Ok(Answer::Dropped) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(unanswered(format!("the link to {} dropped during the call", self.machine), deadline)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                lock(&self.pending).take();
                if self.closes_on_silence {
                    self.close();
                }
                Err(unanswered(format!("{} did not answer in {} s", self.machine, deadline.within.as_secs_f32()), deadline))
            }
        }
    }
}

fn takes(surface: Option<&Surface>, method: &str, field: &str) -> bool {
    surface.is_some_and(|surface| surface.missing(method, &json!({ field: true })).is_none())
}

#[cfg(test)]
mod tests {
    use super::super::queue::{Inbox, queue};
    use super::super::relay::Stream;
    use super::*;

    /// A connection for ends whose machine reads and never answers.
    #[cfg(unix)]
    fn silent() -> (Arc<Conn>, Inbox) {
        let (tx, inbox) = queue();
        let argv = ["sh", "-c", "exec cat >/dev/null"].map(str::to_owned);
        (Conn::closing_on_silence("box", Relay::spawn(&argv, Stream::Call, tx).unwrap(), None, "0".to_owned()), inbox)
    }

    #[cfg(unix)]
    fn within(within: Duration) -> Deadline<'static> {
        Deadline { within, write_line: Duration::from_secs(30), changes: true, op_id: None }
    }

    #[cfg(unix)]
    #[test]
    fn a_call_with_no_time_left_is_not_sent_and_leaves_the_stream_open() {
        let (conn, _inbox) = silent();
        let error = conn.call("session.stop", json!({}), within(Duration::ZERO)).unwrap_err();
        assert!(error.message.contains("nothing changed"), "{}", error.message);
        assert!(!conn.is_closed());
    }

    #[cfg(unix)]
    #[test]
    fn a_closed_stream_gives_a_call_back_unsent() {
        let (conn, _inbox) = silent();
        conn.close();
        assert!(conn.call_while_open("session.stop", json!({}), within(Duration::from_secs(30))).is_none());
    }

    #[test]
    fn a_ktrl_without_a_surface_is_not_known_to_take_a_field() {
        let surface = |fields: &[&str]| -> Surface { serde_json::from_value(json!({ "ops": { "input.active": fields }, "capabilities": [] })).unwrap() };
        assert!(!takes(None, "input.active", "no_input"), "it would drop the field and take the report as input");
        assert!(!takes(Some(&surface(&["app", "relayed"])), "input.active", "no_input"));
        assert!(takes(Some(&surface(&["app", "no_input", "relayed"])), "input.active", "no_input"));
    }
}
