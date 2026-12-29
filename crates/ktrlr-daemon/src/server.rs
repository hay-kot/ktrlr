use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::io::{self, BufReader, Read, Write};
use std::net::Shutdown;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ktrlr_ops::agent::asks::{AskActor, AskActorKind};
use ktrlr_ops::{Catalog, Effect};
use ktrlr_proto::{ErrorKind, HelloParams, HelloResult, Message, RpcError, SubscribeParams, SubscribeResult, read_line, reply, write_line};
use serde_json::{Value, json};

use crate::events::{Subscription, snapshot, write_events};
use crate::platform::{Listener, READ_POLL, Stream, peer_pid};
use crate::{Caller, Daemon, Inner, lock};

const DAEMON_METHODS: [&str; 5] = ["hello", "events.subscribe", "daemon.status", "daemon.stop", "daemon.surface"];

/// How long a stopping daemon waits for calls that only read. A client gives the whole stop 5 s.
const READS_GRACE: Duration = Duration::from_secs(1);
/// How long a call must have waited, for the state, a person, an agent or `hc`, before a stop gives up on it. The state is held for
/// milliseconds at a time, so a call that waits this long for it waits on something stuck and cannot get further.
const WAITS_GRACE: Duration = Duration::from_secs(2);
/// How long a stop waits for a change under way: longer than the daemon's own work for any op may take, plugin fetches included.
const WRITES_GRACE: Duration = Duration::from_secs(300);
const _: () = assert!(WRITES_GRACE.as_secs() > ::plugins::fetch::OP_LIMIT.as_secs());
/// How long a stop waits for the config watches and the plugin reload to end, together. A reload takes milliseconds; one that waits
/// longer waits on the state of a stuck call, which `WAITS_GRACE` gives up on too.
const WATCH_STOP_WAIT: Duration = Duration::from_secs(2);

/// What the call of one connection would lose if the process ended now.
#[derive(Default)]
struct Call {
    changes: AtomicBool,
    waits_since: Mutex<Option<Instant>>,
}

impl Call {
    fn may_be_left(&self, stopped: Instant) -> bool {
        let stopping_for = stopped.elapsed();
        let waits = lock(&self.waits_since).is_some_and(|since| since.elapsed() >= WAITS_GRACE);
        stopping_for >= WRITES_GRACE || (stopping_for >= READS_GRACE && (waits || !self.changes.load(Ordering::SeqCst)))
    }
}

thread_local! {
    static CALL: RefCell<Option<Arc<Call>>> = const { RefCell::new(None) };
}

/// Runs `wait`, which changes nothing, so a stop does not wait for this thread's call while it lasts.
pub(crate) fn waiting<T>(wait: impl FnOnce() -> T) -> T {
    let Some(call) = CALL.with_borrow(Clone::clone) else { return wait() };
    *lock(&call.waits_since) = Some(Instant::now());
    let done = wait();
    *lock(&call.waits_since) = None;
    done
}

fn only_reads(method: &str) -> bool {
    static READS: LazyLock<HashSet<&'static str>> = LazyLock::new(|| Catalog::all().iter().filter(|op| op.spec.effect == Effect::Read).map(|op| op.spec.name).collect());
    READS.contains(method)
}

/// Clones of the open connection streams, so `stop` can shut them all down.
#[derive(Default)]
pub(crate) struct Connections {
    next_id: u64,
    streams: HashMap<u64, Stream>,
    /// The process of each connection whose hello named a ktrlr app, for `debug.stats`.
    apps: HashMap<u64, u32>,
}

/// The processes of the ktrlr apps connected now.
pub(crate) fn app_pids(inner: &Inner) -> Vec<u32> {
    let mut pids: Vec<u32> = lock(&inner.connections).apps.values().copied().collect();
    pids.sort_unstable();
    pids.dedup();
    pids
}

impl Daemon {
    /// Accepts connections, one thread each, until `stop`. Returns once every connection thread has ended, except those
    /// whose call would lose nothing (`Call::may_be_left`): a read of a file on a dead mount never ends.
    pub fn serve(&self, listener: Listener) -> anyhow::Result<()> {
        let inner = &self.inner;
        *lock(&inner.socket) = listener.local_addr()?.as_pathname().map(|p| p.to_path_buf());
        let mut threads: Vec<(JoinHandle<()>, Arc<Call>)> = Vec::new();
        while !inner.stopping.load(Ordering::SeqCst) {
            let stream = match listener.accept() {
                Ok((stream, _)) => stream,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    tracing::warn!(error = %e, "accept failed");
                    continue;
                }
            };
            // The wake-up connection from `stop` lands here too.
            if inner.stopping.load(Ordering::SeqCst) {
                break;
            }
            threads.retain(|(t, _)| !t.is_finished());
            let (inner, call) = (Arc::clone(inner), Arc::new(Call::default()));
            let served = Arc::clone(&call);
            threads.push((thread::spawn(move || serve_connection(&inner, stream, &served)), call));
        }
        let stopped = Instant::now();
        // Since when every call left may be left. A call that gets the state at last shows as waiting for an instant longer.
        let mut left_since: Option<Instant> = None;
        loop {
            threads.retain(|(t, _)| !t.is_finished());
            left_since = threads.iter().all(|(_, call)| call.may_be_left(stopped)).then(|| left_since.unwrap_or_else(Instant::now));
            if threads.is_empty() || left_since.is_some_and(|since| since.elapsed() >= Duration::from_millis(100)) {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        if !threads.is_empty() {
            tracing::warn!(calls = threads.len(), "the daemon stops without waiting for calls that do not end");
        }
        Ok(())
    }

    /// Kills the forward ssh processes and the conversation agents at once, for an exit that skips `stop` and `Drop`.
    pub(crate) fn kill_children(&self) {
        self.inner.forwards.kill_now();
        self.inner.conversation_groups.kill_all();
    }

    /// Ends `serve`: wakes `accept`, shuts down every connection and ends every
    /// subscription so no thread stays blocked.
    pub fn stop(&self) {
        let inner = &self.inner;
        inner.stopping.store(true, Ordering::SeqCst);
        inner.wake_nappers();
        // First, before anything that can block: a stop stuck past the exit-with grace ends in
        // `process::exit`, and forward ssh left running would outlive the daemon.
        inner.forwards.close_all();
        inner.conversation_groups.kill_all();
        crate::scheduler::wake(inner);
        inner.asks_wake.notify();
        crate::inbox::wake(inner);
        inner.push_signal.stop();
        crate::run_service::cancel_all(inner);
        if let Some(socket) = lock(&inner.socket).clone() {
            let _ = Stream::connect(socket);
        }
        crate::machines::stop(inner);
        crate::share::shutdown(inner);
        for stream in lock(&inner.connections).streams.values() {
            let _ = stream.shutdown(Shutdown::Both);
        }
        // Waited for, so that nothing writes into the homes once a stop returns: the daemon.json watch first, as it wakes the plugin reload.
        // Each can wait on the state that a stuck call holds, so the wait has an end.
        let until = Instant::now() + WATCH_STOP_WAIT;
        let config_watcher = lock(&inner.config_watcher).take();
        if let Some(watch) = config_watcher {
            watch.stop(until);
        }
        crate::actions::stop(inner, until);
        crate::plugins::stop(inner, until);
        // Last: a stuck call may hold the state for good, and then this thread stays here with nothing left to lose.
        CALL.with_borrow(|call| call.iter().for_each(|call| call.changes.store(false, Ordering::SeqCst)));
        let mut state = inner.state();
        crate::conversation::close_inputs(inner, &mut state);
        state.hub.close();
    }
}

fn serve_connection(inner: &Arc<Inner>, stream: Stream, call: &Arc<Call>) {
    CALL.set(Some(Arc::clone(call)));
    let Ok(registered) = stream.try_clone() else { return };
    let id = {
        let mut connections = lock(&inner.connections);
        connections.next_id += 1;
        let id = connections.next_id;
        connections.streams.insert(id, registered);
        id
    };
    // `stop` sets the flag before it walks the registry, so a connection that
    // registers after the walk sees the flag here.
    if inner.stopping.load(Ordering::SeqCst) {
        let _ = stream.shutdown(Shutdown::Both);
    } else if let Err(e) = stream.set_write_timeout(Some(inner.options.write_timeout)).and_then(|()| talk(inner, id, &stream, call)) {
        tracing::debug!(error = %e, "connection ended");
    }
    let _ = stream.shutdown(Shutdown::Both);
    let mut connections = lock(&inner.connections);
    connections.streams.remove(&id);
    connections.apps.remove(&id);
}

enum Outcome {
    Reply(Result<Value, RpcError>),
    Subscribed { reply: Value, extra: Vec<Value>, subscription: Subscription, topics: Vec<ktrlr_proto::Topic> },
    Stop,
}

/// Reads a connection, and from the daemon's stop on reads EOF. Where a read blocks until the peer writes
/// ([`READ_POLL`] `None`), the shutdown in `stop` wakes it; elsewhere it wakes on the poll to look.
struct ConnReader {
    stream: Stream,
    inner: Arc<Inner>,
}

impl ConnReader {
    fn new(inner: &Arc<Inner>, stream: &Stream) -> io::Result<Self> {
        let stream = stream.try_clone()?;
        stream.set_read_timeout(READ_POLL)?;
        Ok(ConnReader { stream, inner: Arc::clone(inner) })
    }
}

impl Read for ConnReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.stream.read(buf) {
                Err(e) if READ_POLL.is_some() && matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                    if self.inner.stopping.load(Ordering::SeqCst) {
                        return Ok(0);
                    }
                }
                done => return done,
            }
        }
    }
}

fn talk(inner: &Arc<Inner>, connection: u64, stream: &Stream, call: &Call) -> io::Result<()> {
    let mut reader = BufReader::new(ConnReader::new(inner, stream)?);
    let mut out = stream.try_clone()?;
    let mut caller: Option<Caller> = None;
    let mut greeted = false;
    let mut from_hub = false;
    let mut client: Option<String> = None;
    let mut device: Option<String> = None;
    let mut buf = Vec::new();
    loop {
        match read_line(&mut reader, &mut buf) {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                let error = RpcError::new(ErrorKind::ParseError, e.to_string());
                return write_line(&mut out, &reply(Value::Null, Err(error)));
            }
            Err(e) => return Err(e),
        }
        let parsed = match std::str::from_utf8(&buf) {
            Ok(line) if line.trim().is_empty() => continue,
            Ok(line) => Message::parse(line),
            Err(e) => Err(RpcError::new(ErrorKind::ParseError, e.to_string())),
        };
        let (id, method, params) = match parsed {
            Ok(Message::Request { id, method, params }) => (id, method, params),
            Ok(_) => continue,
            Err(error) => {
                write_line(&mut out, &reply(Value::Null, Err(error)))?;
                continue;
            }
        };
        let outcome = if method == "hello" {
            Outcome::Reply(hello(inner, params).map(|(result, hello)| {
                greeted = true;
                from_hub = hello.client.as_deref().is_some_and(|client| client.starts_with(ktrlr_proto::HUB_CLIENT));
                client = hello.client.clone();
                device = hello.device.clone().filter(|device| !device.trim().is_empty());
                if client.as_deref().is_some_and(|client| client.starts_with(ktrlr_proto::APP_CLIENT))
                    && let Some(pid) = peer_pid(stream)
                {
                    lock(&inner.connections).apps.insert(connection, pid);
                }
                caller = hello.caller.map(|raw| {
                    let mut caller = Caller::from_hello(&inner.machines.machine_id, raw);
                    caller.agent = hello.agent.clone().filter(|agent| !agent.is_empty());
                    let proof = hello.token.as_deref().filter(|_| caller.foreign_machine.is_none()).and_then(|token| crate::session_token::proof(inner, &caller.id, token));
                    caller.verified = proof.is_some();
                    if let Some(crate::session_token::Proof::Agent(name)) = proof {
                        caller.agent = Some(name);
                    }
                    caller
                });
                result
            }))
        } else if !greeted {
            Outcome::Reply(Err(RpcError::new(ErrorKind::InvalidRequest, "call hello first")))
        } else {
            let held = ktrlr_proto::held_reply(&method, &params).is_some();
            let started = Instant::now();
            call.changes.store(!only_reads(&method), Ordering::SeqCst);
            let running = inner.running_ops.begin(&method, &params, &id, client.as_deref());
            let mut params = params;
            // A hub passes on what its own edge wrote: it alone saw who called.
            if !from_hub
                && SETTLES_ASK.contains(&method.as_str())
                && let Some(fields) = params.as_object_mut()
            {
                let by = asked_by(caller.as_ref(), client.as_deref(), device.as_deref());
                fields.insert("by".to_owned(), json!(by));
            }
            if VOUCHED_BY.contains(&method.as_str())
                && let Some(fields) = params.as_object_mut()
            {
                vouch_for_caller(inner, caller.as_ref(), from_hub, fields);
            }
            let outcome = dispatch(inner, caller.as_ref(), from_hub, &method, params);
            drop(running);
            if !matches!(outcome, Outcome::Stop) {
                call.changes.store(false, Ordering::SeqCst);
            }
            if let Outcome::Reply(result) = &outcome {
                log_op(&OpLog { method: &method, request: &id, client: client.as_deref(), caller: caller.as_ref(), took: started.elapsed(), held }, result);
            }
            outcome
        };
        match outcome {
            Outcome::Reply(result) => {
                let read = result.as_ref().ok().filter(|_| method == "ask.wait").and_then(|reply| crate::late_answers::read_by_its_agent(caller.as_ref(), reply));
                let line = reply(id, result);
                crate::meter::sent("reply", &method, &line);
                write_line(&mut out, &line)?;
                // Only once the reply went: the agent can have ended the `ktrl` that waited.
                if let Some(ask) = read {
                    crate::late_answers::note_read(inner, &ask);
                }
            }
            Outcome::Stop => {
                write_line(&mut out, &reply(id, Ok(json!({}))))?;
                Daemon { inner: Arc::clone(inner) }.stop();
                return Ok(());
            }
            Outcome::Subscribed { reply: result, extra, subscription, topics } => {
                let line = reply(id, Ok(result));
                crate::meter::sent("reply", &method, &line);
                return subscribed(inner, stream, reader, line, extra, subscription, topics);
            }
        }
    }
}

/// Hands the socket's write side to a writer thread, which sends the reply
/// before any event, and keeps reading (and ignoring) lines until EOF.
fn subscribed(inner: &Arc<Inner>, stream: &Stream, mut reader: BufReader<ConnReader>, line: Value, extra: Vec<Value>, subscription: Subscription, topics: Vec<ktrlr_proto::Topic>) -> io::Result<()> {
    let mut out = stream.try_clone()?;
    let writer_inner = Arc::clone(inner);
    thread::spawn(move || {
        let resync = |sub: &Subscription| -> io::Result<Vec<(u64, ktrlr_proto::Snapshot)>> {
            let state = writer_inner.state();
            sub.behind.store(false, Ordering::SeqCst);
            while sub.rx.try_recv().is_ok() {}
            let own = snapshot(&state, &topics).map_err(io::Error::other)?;
            let mut all = vec![(state.hub.seq(), own)];
            all.extend(crate::machines::remote_snapshots(&state, &topics));
            Ok(all)
        };
        if let Err(e) = write_events(&mut out, line, extra, subscription, resync, writer_inner.options.heartbeat) {
            tracing::debug!(error = %e, "subscriber ended");
        }
        let _ = out.flush();
        let _ = out.shutdown(Shutdown::Both);
    });
    let mut buf = Vec::new();
    while matches!(read_line(&mut reader, &mut buf), Ok(true)) {}
    Ok(())
}

/// An op this slow is logged, unless the daemon holds its reply on purpose (`held_reply`).
pub(crate) const SLOW_OP: Duration = Duration::from_secs(2);

struct OpLog<'a> {
    method: &'a str,
    request: &'a Value,
    client: Option<&'a str>,
    caller: Option<&'a Caller>,
    took: Duration,
    held: bool,
}

/// What `log_op` writes for one answered op, so a test can check the levels without a subscriber.
#[derive(Debug, PartialEq)]
enum OpLevel {
    Warn,
    Debug,
    Trace,
}

/// A fault (internal) and an op the daemon does not know are its own news; every other error is an answer the client
/// handles (a refusal), or a machine that is offline, which the link log reports once rather than per call.
fn op_level(result: &Result<Value, RpcError>, took: Duration, held: bool) -> OpLevel {
    match result {
        Err(e) if matches!(e.data.kind, ErrorKind::Internal | ErrorKind::UnknownMethod) => OpLevel::Warn,
        Err(_) => OpLevel::Debug,
        Ok(_) if !held && took >= SLOW_OP => OpLevel::Warn,
        Ok(_) => OpLevel::Trace,
    }
}

/// One line per answered op with what ties it to the client's side: the op, the request id on this connection, the
/// client's name from `hello`, and the session it acts for. Never the params or the reply: they can hold prompts. A refusal
/// logs only its kind, because its message can quote a param; a fault logs its message redacted.
fn log_op(op: &OpLog, result: &Result<Value, RpcError>) {
    let (method, request, client, caller, took_ms) = (op.method, op.request, op.client.unwrap_or("-"), op.caller.map_or("-", |c| c.id.as_str()), op.took.as_millis() as u64);
    match (op_level(result, op.took, op.held), result) {
        (OpLevel::Warn, Err(e)) => tracing::warn!(op = method, %request, client, caller, took_ms, kind = e.data.kind.as_str(), "op failed: {}", ktrlr_proto::log::redact(&e.message)),
        (OpLevel::Warn, Ok(_)) => tracing::warn!(op = method, %request, client, caller, took_ms, "slow op"),
        (_, Err(e)) => tracing::debug!(op = method, %request, client, caller, took_ms, kind = e.data.kind.as_str(), "op refused"),
        (_, Ok(_)) => tracing::trace!(op = method, %request, client, caller, took_ms, "op"),
    }
}

/// The ops whose `by` this edge writes, over anything the caller put there.
const SETTLES_ASK: &[&str] = &["ask.answer", "ask.reply", "ask.cancel", "ask.withdraw"];

/// Share ops whose effect depends on who called: an Editor a person made answers the agent, and only a person sets the level.
const VOUCHED_BY: &[&str] = &["share.role", "share.level"];

/// Writes `by`, who made the call, as this edge saw it: a caller never chooses it. A hub's `by` stands, since only the hub saw its caller;
/// a hub too old to write one vouches for nobody, so the call counts as no person's.
fn vouch_for_caller(inner: &Inner, caller: Option<&Caller>, from_hub: bool, fields: &mut serde_json::Map<String, Value>) {
    use ktrlr_ops::agent::share::{ShareDecider, ShareDeciderKind};
    if !from_hub {
        fields.insert("by".to_owned(), json!(crate::share::caller_decider(&inner.state(), caller)));
    } else if !fields.contains_key("by") {
        fields.insert("by".to_owned(), json!(ShareDecider { kind: ShareDeciderKind::Other, name: "a call through an older hub".to_owned() }));
    }
}

/// Who a call that settles an ask comes from: the app and the phone act for a person, a caller that proved its session is its
/// agent, and everything else is unknown.
fn asked_by(caller: Option<&Caller>, client: Option<&str>, device: Option<&str>) -> AskActor {
    let at_screen = client.is_some_and(|client| client.starts_with(ktrlr_proto::APP_CLIENT) || client == ktrlr_proto::PHONE_CLIENT);
    let (kind, name) = match caller {
        Some(caller) if caller.verified => (AskActorKind::Agent, Some(caller.agent.clone().unwrap_or_else(|| caller.id.clone()))),
        Some(caller) => (AskActorKind::Unknown, Some(caller.id.clone())),
        None if at_screen => (AskActorKind::Person, None),
        None => (AskActorKind::Unknown, None),
    };
    AskActor { kind, name, device: device.map(str::to_owned) }
}

fn dispatch(inner: &Arc<Inner>, caller: Option<&Caller>, from_hub: bool, method: &str, params: Value) -> Outcome {
    match method {
        "events.subscribe" => subscribe(inner, params),
        "daemon.status" => Outcome::Reply(Ok(status(inner))),
        "daemon.surface" => {
            let own = crate::surface::own();
            Outcome::Reply(Ok(serde_json::json!({"hash": own.hash, "surface": own.surface})))
        }
        "daemon.stop" => Outcome::Stop,
        _ => Outcome::Reply(crate::call(inner, caller, method, params).map(|mut reply| {
            crate::machines::qualify::reply(ktrlr_ops::core::machines::LOCAL, method, &mut reply);
            if !from_hub {
                crate::machines::memory_route::names_out(inner, method, &mut reply);
            }
            reply
        })),
    }
}

fn hello(inner: &Inner, params: Value) -> Result<(Value, HelloParams), RpcError> {
    let params: HelloParams = serde_json::from_value(params).map_err(|e| RpcError::new(ErrorKind::InvalidParams, e.to_string()))?;
    let generations = crate::surface::generations();
    if let Some(generation) = params.generation.filter(|g| !generations.contains(g)) {
        let said = crate::surface::generations_said();
        let noun = if generations.len() == 1 { "generation" } else { "generations" };
        return Err(RpcError::new(ErrorKind::UnsupportedGeneration, format!("protocol generation {generation} not supported")).hint(format!("this daemon speaks {noun} {said}")));
    }
    inner.machines.owner.hello(params.client.as_deref(), params.channel.as_deref());
    let (owner, channel) = inner.machines.owner.owner();
    let mut methods: Vec<String> = DAEMON_METHODS.iter().copied().chain(inner.router.methods()).map(str::to_string).collect();
    methods.sort_unstable();
    let result = HelloResult {
        // The client's own generation, inside the bridge window too: it reads the answer by that generation's rules.
        generation: params.generation.unwrap_or(generations[0]),
        version: crate::surface::version_for(params.client.as_deref()),
        machine_id: inner.machines.machine_id.clone(),
        methods,
        features: ktrlr_proto::surface::CAPABILITIES.iter().map(|c| (*c).to_owned()).collect(),
        surface: crate::surface::own().hash.clone(),
        owner,
        channel,
    };
    let result = serde_json::to_value(result).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))?;
    Ok((result, params))
}

fn subscribe(inner: &Arc<Inner>, params: Value) -> Outcome {
    let params: SubscribeParams = match serde_json::from_value(params) {
        Ok(params) => params,
        Err(e) => return Outcome::Reply(Err(RpcError::new(ErrorKind::InvalidParams, e.to_string()))),
    };
    let sessions = params.topics.is_empty() || params.topics.contains(&ktrlr_proto::Topic::Sessions);
    if sessions && crate::agent_sessions::has_active(&inner.state()) {
        crate::agent_sessions::ensure_watching(inner);
    }
    let mut state = inner.state();
    let snapshot = match snapshot(&state, &params.topics) {
        Ok(snapshot) => snapshot,
        Err(error) => return Outcome::Reply(Err(error)),
    };
    let subscription = state.hub.subscribe(params.topics.clone(), inner.options.queue_len);
    let extra = crate::machines::remote_snapshots(&state, &params.topics)
        .into_iter()
        .map(|(seq, snapshot)| ktrlr_proto::notification("snapshot", serde_json::json!({ "seq": seq, "snapshot": snapshot })))
        .collect();
    let result = SubscribeResult { seq: subscription.seq, snapshot };
    match serde_json::to_value(result) {
        Ok(reply) => Outcome::Subscribed { reply, extra, subscription, topics: params.topics },
        Err(e) => Outcome::Reply(Err(RpcError::new(ErrorKind::Internal, e.to_string()))),
    }
}

fn status(inner: &Inner) -> Value {
    let paths = &inner.options.paths;
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "machine_id": inner.machines.machine_id,
        "pid": std::process::id(),
        "socket": lock(&inner.socket).clone().unwrap_or_else(|| paths.socket.clone()),
        "data_home": paths.data_home,
        "config_home": paths.config_home,
        "started_at": inner.started_at,
    })
}

#[cfg(test)]
mod op_log_tests {
    use super::*;

    /// What the log writer puts down for the events `log` sends, at debug.
    fn logged(log: impl FnOnce()) -> String {
        #[derive(Clone, Default)]
        struct Buffer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
        impl std::io::Write for Buffer {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let buffer = Buffer::default();
        let out = buffer.clone();
        let subscriber = tracing_subscriber::fmt().with_max_level(tracing::Level::DEBUG).with_ansi(false).with_writer(move || ktrlr_proto::log::OneLine(out.clone())).finish();
        tracing::subscriber::with_default(subscriber, log);
        String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap()
    }

    #[test]
    fn an_op_log_line_never_quotes_a_request_value_and_stays_on_one_line() {
        let op = OpLog { method: "task.list", request: &json!(7), client: Some("test"), caller: None, took: Duration::from_millis(5), held: false };
        let refused = Err(RpcError::new(ErrorKind::InvalidParams, r#"invalid type: string "tok3n", expected u32"#));
        let fault = Err(RpcError::new(ErrorKind::Internal, "kv store holds bad JSON: \"tok3n\"\n2026-01-01T00:00:00Z ERROR forged"));
        let log = logged(|| {
            log_op(&op, &refused);
            log_op(&op, &fault);
        });
        assert!(!log.contains("tok3n"), "{log}");
        assert_eq!(log.lines().count(), 2, "one line per op: {log}");
        assert!(log.lines().next().is_some_and(|line| line.contains("op refused") && line.contains("invalid_params")), "{log}");
    }

    #[test]
    fn faults_and_slow_ops_are_warned_and_refusals_are_not() {
        let fails = |kind| Err(RpcError::new(kind, "x"));
        let quick = Duration::from_millis(5);
        assert_eq!(op_level(&fails(ErrorKind::Internal), quick, false), OpLevel::Warn);
        assert_eq!(op_level(&fails(ErrorKind::UnknownMethod), quick, false), OpLevel::Warn);
        for refusal in [ErrorKind::NotFound, ErrorKind::Invalid, ErrorKind::InvalidParams, ErrorKind::Conflict, ErrorKind::Unavailable] {
            assert_eq!(op_level(&fails(refusal), quick, false), OpLevel::Debug, "{refusal:?}");
        }
        assert_eq!(op_level(&Ok(json!({})), SLOW_OP, false), OpLevel::Warn, "slow");
        assert_eq!(op_level(&Ok(json!({})), SLOW_OP * 10, true), OpLevel::Trace, "a held reply is slow on purpose");
        assert_eq!(op_level(&Ok(json!({})), quick, false), OpLevel::Trace);
    }
}

#[cfg(test)]
mod actor_tests {
    use super::*;

    #[test]
    fn who_settles_an_ask_goes_by_the_client_and_what_its_caller_proved() {
        let caller = |verified| {
            let mut caller = Caller::from_hello("m-1", "s-1".to_owned());
            caller.verified = verified;
            caller.agent = Some("claude".into());
            caller
        };
        let actor = |kind, name: Option<&str>, device: Option<&str>| AskActor { kind, name: name.map(str::to_owned), device: device.map(str::to_owned) };
        let app = format!("{}1.0", ktrlr_proto::APP_CLIENT);
        assert_eq!(asked_by(None, Some(&app), Some("demo-mac")), actor(AskActorKind::Person, None, Some("demo-mac")));
        assert_eq!(asked_by(None, Some(ktrlr_proto::PHONE_CLIENT), None), actor(AskActorKind::Person, None, None));
        assert_eq!(asked_by(Some(&caller(true)), Some("ktrl 1.0"), None), actor(AskActorKind::Agent, Some("claude"), None));
        assert_eq!(asked_by(Some(&caller(false)), Some("ktrl 1.0"), None), actor(AskActorKind::Unknown, Some("s-1"), None));
        assert_eq!(asked_by(None, Some("ktrl 1.0"), None), actor(AskActorKind::Unknown, None, None));
    }
}

#[cfg(test)]
mod stop_tests {
    use super::*;

    fn say(stream: &Stream, method: &str, params: Value) {
        let mut out = stream.try_clone().unwrap();
        write_line(&mut out, &json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params})).unwrap();
    }

    fn greeted(socket: &std::path::Path) -> (Stream, BufReader<Stream>) {
        let stream = Stream::connect(socket).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        say(&stream, "hello", json!({"generation": ktrlr_proto::GENERATION}));
        assert!(read_line(&mut reader, &mut Vec::new()).unwrap());
        (stream, reader)
    }

    #[test]
    fn a_stop_ends_serve_while_a_stuck_call_holds_the_state() {
        // Not the system's temp folder: on macOS its path is too long for a socket.
        let root = tempfile::Builder::new().prefix("kd-").tempdir_in(if cfg!(windows) { std::env::temp_dir() } else { "/tmp".into() }).unwrap();
        let daemon = Daemon::open_for_test(root.path());
        let socket = daemon.inner.options.paths.socket.clone();
        let listener = Listener::bind(&socket).unwrap();
        let serving = daemon.clone();
        let serve = thread::spawn(move || serving.serve(listener));
        let (write, _write_replies) = greeted(&socket);
        let (stop, mut stop_replies) = greeted(&socket);

        let held = daemon.inner.state();
        say(&write, "task.create", json!({"title": "queued", "type": "epic"}));
        say(&stop, "daemon.stop", json!({}));
        assert!(read_line(&mut stop_replies, &mut Vec::new()).unwrap(), "the stop is answered");
        test_support::wait_for("serve to return", || serve.is_finished());
        drop(held);
        serve.join().unwrap().unwrap();
    }

    #[test]
    fn a_stop_leaves_reads_and_calls_that_wait_but_not_a_change_under_way() {
        let ago = |secs| Instant::now().checked_sub(Duration::from_secs(secs)).unwrap();
        let call = |changes, waits_since| Call { changes: AtomicBool::new(changes), waits_since: Mutex::new(waits_since) };
        assert!(!call(false, None).may_be_left(Instant::now()), "a read gets a moment to end");
        assert!(call(false, None).may_be_left(ago(2)));
        assert!(!call(true, None).may_be_left(ago(200)), "a change under way is waited for");
        assert!(!call(true, Some(Instant::now())).may_be_left(ago(200)), "a change that just began to wait for the state still gets it");
        assert!(call(true, Some(ago(3))).may_be_left(ago(2)));
        assert!(call(true, None).may_be_left(ago(301)));
    }
}
