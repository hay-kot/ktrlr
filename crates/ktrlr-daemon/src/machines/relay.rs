//! One transport process to a remote daemon: `ssh ... ktrl daemon stdio`, or
//! whatever `machines.<name>.argv` names. Lines in and out, with deadlines.

use std::io::{self, BufReader, Write};
use std::process::{Child, Stdio};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ktrlr_proto::{ErrorKind, HelloParams, HelloResult, Message, RpcError, read_line, request};
use serde_json::{Value, json};

use super::queue::{Inbox, Sink};

/// How much a login shell may print before hello. More than this is a broken transport, not a banner.
pub(super) const NOISE_LIMIT: usize = 64 << 10;
/// What is kept of the transport's stderr, to say why it ended.
const STDERR_KEPT: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stream {
    Call,
    Events,
}

pub(super) enum Line {
    Text(String),
    Eof,
}

pub(super) struct Input {
    pub stream: Stream,
    pub line: Line,
}

type WriteJob = (Vec<u8>, Sender<io::Result<()>>);

pub(super) struct Relay {
    pub stream: Stream,
    child: Child,
    writer: Sender<WriteJob>,
    stderr: Arc<Mutex<String>>,
}

impl Relay {
    /// Starts `argv`. Its stdout lines arrive on `sink` as `Input`, then one `Eof`. A full `sink` stops the reading, so the transport waits.
    pub(super) fn spawn(argv: &[String], stream: Stream, sink: Sink) -> io::Result<Relay> {
        let program = argv.first().ok_or_else(|| io::Error::other("the transport argv is empty"))?;
        let mut command = super::catalog::transport_command(argv).ok_or_else(|| io::Error::other("the transport argv is empty"))?;
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = spawn::spawn(&mut command).map_err(|e| io::Error::new(e.kind(), format!("cannot start {program}: {e}")))?;
        let mut stdin = child.stdin.take().expect("stdin was piped");
        let stdout = child.stdout.take().expect("stdout was piped");
        let mut stderr_pipe = child.stderr.take().expect("stderr was piped");

        std::thread::Builder::new().name("ktrl-link-read".into()).spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut buf = Vec::new();
            while matches!(read_line(&mut reader, &mut buf), Ok(true)) {
                let text = String::from_utf8_lossy(&buf).into_owned();
                if sink.send(Input { stream, line: Line::Text(text) }).is_err() {
                    return;
                }
            }
            let _ = sink.send(Input { stream, line: Line::Eof });
        })?;

        let stderr = Arc::new(Mutex::new(String::new()));
        let kept = Arc::clone(&stderr);
        std::thread::Builder::new().name("ktrl-link-stderr".into()).spawn(move || {
            let mut chunk = [0u8; 512];
            while let Ok(n) = io::Read::read(&mut stderr_pipe, &mut chunk) {
                if n == 0 {
                    break;
                }
                let mut kept = crate::lock(&kept);
                kept.push_str(&String::from_utf8_lossy(&chunk[..n]));
                if kept.len() > STDERR_KEPT {
                    let mut cut = kept.len() - STDERR_KEPT;
                    while !kept.is_char_boundary(cut) {
                        cut += 1;
                    }
                    kept.drain(..cut);
                }
            }
        })?;

        // A blocking write to a frozen transport has no timeout of its own, so the caller waits for the writer thread's answer instead.
        let (writer, jobs) = channel::<WriteJob>();
        std::thread::Builder::new().name("ktrl-link-write".into()).spawn(move || {
            for (bytes, done) in jobs {
                let _ = done.send(stdin.write_all(&bytes).and_then(|()| stdin.flush()));
            }
        })?;
        Ok(Relay { stream, child, writer, stderr })
    }

    /// Sends one JSON line. Fails when the write does not finish in `deadline`.
    pub(super) fn send(&self, message: &Value, deadline: Duration) -> Result<(), String> {
        let mut bytes = serde_json::to_vec(message).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        let (done, written) = channel();
        self.writer.send((bytes, done)).map_err(|_| "the transport closed its input".to_owned())?;
        match written.recv_timeout(deadline) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(format!("write to the transport failed: {e}")),
            Err(_) => Err(format!("a write to the transport did not finish in {} s", deadline.as_secs_f32())),
        }
    }

    /// What the transport printed on stderr, trimmed, for an error message.
    pub(super) fn stderr(&self) -> String {
        crate::lock(&self.stderr).trim().to_owned()
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Debug)]
pub(super) enum HandshakeError {
    /// The transport ended, timed out or wrote too much noise.
    Transport(String),
    /// The remote refused this protocol generation or answered another one.
    Generation(String),
}

pub(super) struct Hello {
    pub result: HelloResult,
    /// What the login shell printed before the reply, when it printed anything.
    pub noise: Option<String>,
}

/// The next line of `stream` on `inbox`, until `until`. `stop` is polled every 100 ms so a stopping daemon does not wait out the deadline.
pub(super) fn next_line(inbox: &Inbox, stream: Stream, until: Instant, stop: &dyn Fn() -> bool) -> Result<String, String> {
    loop {
        if stop() {
            return Err("the daemon is stopping".to_owned());
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("no answer in time".to_owned());
        }
        match inbox.recv_timeout(left.min(Duration::from_millis(100))) {
            Ok(Input { stream: from, line: Line::Text(text) }) if from == stream => return Ok(text),
            Ok(Input { stream: from, line: Line::Eof }) => {
                return Err(if from == stream { "the transport ended".to_owned() } else { "the other stream of the link ended".to_owned() });
            }
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err("the transport ended".to_owned()),
        }
    }
}

/// Reads lines until the reply to request `id`, skipping anything that is not that reply, up to [`NOISE_LIMIT`] bytes.
/// Returns the reply and the noise it skipped.
pub(super) fn reply_to(inbox: &Inbox, stream: Stream, id: u64, deadline: Duration, stop: &dyn Fn() -> bool) -> Result<(Result<Value, RpcError>, Option<String>), String> {
    let until = Instant::now() + deadline;
    let mut skipped = 0usize;
    let mut first_noise: Option<String> = None;
    loop {
        let text = next_line(inbox, stream, until, stop).map_err(|e| if e == "no answer in time" { format!("no reply in {} s", deadline.as_secs_f32()) } else { e })?;
        if let Ok(Message::Response { id: got, result }) = Message::parse(&text)
            && got == json!(id)
        {
            let noise = first_noise.map(|first| format!("the login shell printed {skipped} bytes before the reply: {first}"));
            return Ok((result, noise));
        }
        skipped += text.len() + 1;
        first_noise.get_or_insert_with(|| text.chars().take(80).collect());
        if skipped > NOISE_LIMIT {
            return Err(format!("more than {} KiB of output that is not JSON-RPC before the reply: {}", NOISE_LIMIT >> 10, first_noise.unwrap_or_default()));
        }
    }
}

/// `hello` in each generation this daemon speaks, newest first, with ids 1, 2, ...: a machine on an older generation
/// that this one still bridges refuses the newer ones and links in its own.
pub(super) fn hello(relay: &Relay, inbox: &Inbox, connect: Duration, write: Duration, stop: &dyn Fn() -> bool) -> Result<Hello, HandshakeError> {
    let generations = crate::surface::generations();
    let mut refused = None;
    for (id, generation) in (1u64..).zip(generations) {
        let params = HelloParams { generation: Some(*generation), client: Some(format!("{}{}", ktrlr_proto::HUB_CLIENT, env!("CARGO_PKG_VERSION"))), ..HelloParams::default() };
        let sent = relay.send(&request(json!(id), "hello", serde_json::to_value(params).expect("hello params are JSON")), write);
        sent.map_err(HandshakeError::Transport)?;
        let (result, noise) = reply_to(inbox, relay.stream, id, connect, stop).map_err(HandshakeError::Transport)?;
        match result {
            Ok(value) => {
                let result: HelloResult = serde_json::from_value(value).map_err(|e| HandshakeError::Transport(format!("hello reply is not a hello: {e}")))?;
                if !generations.contains(&result.generation) {
                    let said = crate::surface::generations_said();
                    return Err(HandshakeError::Generation(format!("the machine speaks protocol generation {}, this daemon {said}", result.generation)));
                }
                return Ok(Hello { result, noise });
            }
            Err(e) if e.kind() == ErrorKind::UnsupportedGeneration => refused = Some(e),
            Err(e) => return Err(HandshakeError::Transport(format!("hello refused: {}", e.message))),
        }
    }
    let e = refused.expect("a daemon speaks at least one generation");
    Err(HandshakeError::Generation(if e.data.hint.is_empty() { e.message } else { format!("{}: {}", e.message, e.data.hint) }))
}
