use std::collections::HashMap;
use std::io::{self, BufReader, Read, Write};
use std::net::Shutdown;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread::{self, JoinHandle};

use ktrlr_proto::{ErrorKind, GENERATION, HelloParams, HelloResult, Message, RpcError, SubscribeParams, SubscribeResult, read_line, reply, write_line};
use serde_json::{Value, json};

use crate::events::{Subscription, snapshot, write_events};
use crate::platform::{Listener, READ_POLL, Stream};
use crate::{Caller, Daemon, Inner, lock};

const DAEMON_METHODS: [&str; 4] = ["hello", "events.subscribe", "daemon.status", "daemon.stop"];

/// Clones of the open connection streams, so `stop` can shut them all down.
#[derive(Default)]
pub(crate) struct Connections {
    next_id: u64,
    streams: HashMap<u64, Stream>,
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
    } else if let Err(e) = stream.set_write_timeout(Some(inner.options.write_timeout)).and_then(|()| talk(inner, &stream)) {
        tracing::debug!(error = %e, "connection ended");
    }
    let _ = stream.shutdown(Shutdown::Both);
    lock(&inner.connections).streams.remove(&id);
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

fn talk(inner: &Arc<Inner>, stream: &Stream) -> io::Result<()> {
    let mut reader = BufReader::new(ConnReader::new(inner, stream)?);
    let mut out = stream.try_clone()?;
    let mut caller: Option<Caller> = None;
    let mut greeted = false;
    let mut from_hub = false;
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
                caller = hello.caller.map(|raw| {
                    let mut caller = Caller::from_hello(&inner.machines.machine_id, raw);
                    caller.verified = caller.foreign_machine.is_none() && hello.token.as_deref().is_some_and(|token| crate::session_token::verifies(inner, &caller.id, token));
                    caller
                });
                result
            }))
        } else if !greeted {
            Outcome::Reply(Err(RpcError::new(ErrorKind::InvalidRequest, "call hello first")))
        } else {
            dispatch(inner, caller.as_ref(), from_hub, &method, params)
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

fn dispatch(inner: &Arc<Inner>, caller: Option<&Caller>, from_hub: bool, method: &str, params: Value) -> Outcome {
    match method {
        "events.subscribe" => subscribe(inner, params),
        "daemon.status" => Outcome::Reply(Ok(status(inner))),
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
    if let Some(generation) = params.generation.filter(|g| *g != GENERATION) {
        return Err(RpcError::new(ErrorKind::UnsupportedGeneration, format!("protocol generation {generation} not supported")).hint(format!("this daemon speaks generation {GENERATION}")));
    }
    let mut methods: Vec<String> = DAEMON_METHODS.iter().copied().chain(inner.router.methods()).map(str::to_string).collect();
    methods.sort_unstable();
    let result = HelloResult {
        generation: GENERATION,
        version: env!("CARGO_PKG_VERSION").to_string(),
        machine_id: inner.machines.machine_id.clone(),
        methods,
        features: vec![
            "events".into(),
            "inbox".into(),
            "kv".into(),
            "memories".into(),
            "plugins".into(),
            "reviews".into(),
            "runs".into(),
            "sessions".into(),
            "tags".into(),
            "tasks".into(),
            "terminals".into(),
        ],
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
