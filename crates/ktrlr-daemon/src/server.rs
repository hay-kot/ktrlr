use std::collections::HashMap;
use std::io::{self, BufReader, Read, Write};
use std::net::Shutdown;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use ktrlr_proto::{ErrorKind, HelloParams, HelloResult, Message, RpcError, SubscribeParams, SubscribeResult, read_line, reply, write_line};
use serde_json::{Value, json};

use crate::events::{Subscription, snapshot, write_events};
use crate::platform::{Listener, READ_POLL, Stream, peer_pid};
use crate::{Caller, Daemon, Inner, lock};

const DAEMON_METHODS: [&str; 5] = ["hello", "events.subscribe", "daemon.status", "daemon.stop", "daemon.surface"];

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
    /// Accepts connections, one thread each, until `stop`. Returns once every
    /// connection thread has ended.
    pub fn serve(&self, listener: Listener) -> anyhow::Result<()> {
        let inner = &self.inner;
        *lock(&inner.socket) = listener.local_addr()?.as_pathname().map(|p| p.to_path_buf());
        let mut threads: Vec<JoinHandle<()>> = Vec::new();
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
            threads.retain(|t| !t.is_finished());
            let inner = Arc::clone(inner);
            threads.push(thread::spawn(move || serve_connection(&inner, stream)));
        }
        for thread in threads {
            let _ = thread.join();
        }
        Ok(())
    }

    /// Ends `serve`: wakes `accept`, shuts down every connection and ends every
    /// subscription so no thread stays blocked.
    /// Kills the forward ssh processes and the conversation agents at once, for an exit that skips `stop` and `Drop`.
    pub(crate) fn kill_children(&self) {
        self.inner.forwards.kill_now();
        self.inner.conversation_groups.kill_all();
    }

    pub fn stop(&self) {
        let inner = &self.inner;
        inner.stopping.store(true, Ordering::SeqCst);
        inner.wake_nappers();
        // First, before anything that can block: a stop stuck past the exit-with grace ends in
        // `process::exit`, and forward ssh left running would outlive the daemon.
        inner.forwards.close_all();
        inner.conversation_groups.kill_all();
        crate::scheduler::wake(inner);
        crate::inbox::wake(inner);
        crate::run_service::cancel_all(inner);
        if let Some(socket) = lock(&inner.socket).clone() {
            let _ = Stream::connect(socket);
        }
        crate::machines::stop(inner);
        inner.state().hub.close();
        for stream in lock(&inner.connections).streams.values() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

fn serve_connection(inner: &Arc<Inner>, stream: Stream) {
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
    } else if let Err(e) = stream.set_write_timeout(Some(inner.options.write_timeout)).and_then(|()| talk(inner, id, &stream)) {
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

fn talk(inner: &Arc<Inner>, connection: u64, stream: &Stream) -> io::Result<()> {
    let mut reader = BufReader::new(ConnReader::new(inner, stream)?);
    let mut out = stream.try_clone()?;
    let mut caller: Option<Caller> = None;
    let mut greeted = false;
    let mut from_hub = false;
    let mut client: Option<String> = None;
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
            let outcome = dispatch(inner, caller.as_ref(), from_hub, &method, params);
            if let Outcome::Reply(result) = &outcome {
                log_op(&OpLog { method: &method, request: &id, client: client.as_deref(), caller: caller.as_ref(), took: started.elapsed(), held }, result);
            }
            outcome
        };
        match outcome {
            Outcome::Reply(result) => write_line(&mut out, &reply(id, result))?,
            Outcome::Stop => {
                write_line(&mut out, &reply(id, Ok(json!({}))))?;
                Daemon { inner: Arc::clone(inner) }.stop();
                return Ok(());
            }
            Outcome::Subscribed { reply: result, extra, subscription, topics } => {
                let line = reply(id, Ok(result));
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
const SLOW_OP: Duration = Duration::from_secs(2);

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
