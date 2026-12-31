//! One framed connection to herdr-core through `hc connect`: JSON-RPC on
//! channel 0, terminal byte streams on their own channels.

use crate::frame::{SIZE_CONTROL, encode, read_frame};
use crate::types::{KeysResult, Labels, ReadResult, RunSpec, SendOptions, SendResult, Terminal};
use crate::watch::{Filter, Watch};
use crate::{AUTOMATIC_INPUT, CLOSE, CREDIT, DATA, FACTS, FOCUS, RESIZE};
use anyhow::{Context as _, Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn typed<T: serde::de::DeserializeOwned>(method: &str, value: Value) -> Result<T> {
    serde_json::from_value(value).with_context(|| format!("{method}: unexpected reply from core"))
}

pub enum Stream {
    Data(Vec<u8>),
    SizeControl {
        cols: u16,
        rows: u16,
        leads: bool,
    },
    /// The core ended the stream; the payload says why (e.g. the program exited).
    Closed(Value),
    /// The connection to the core dropped. The program is most likely still
    /// running (cores restart and their programs survive), so reattach later.
    Lost,
}

#[derive(Default)]
struct Routes {
    closed: bool,
    automatic_input: HashSet<u32>,
    replies: HashMap<u64, mpsc::Sender<Result<Value, Value>>>,
    streams: HashMap<u32, async_channel::Sender<Stream>>,
    /// Frames for a channel whose attach reply hasn't been handled yet.
    early: HashMap<u32, Vec<Stream>>,
}

#[derive(Debug)]
pub struct RpcError(pub Value);

impl RpcError {
    pub fn kind(&self) -> Option<&str> {
        self.0.pointer("/data/kind").and_then(Value::as_str)
    }
}
impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0.get("message").and_then(Value::as_str).unwrap_or("core call failed"))?;
        if let Some(hint) = self.0.pointer("/data/hint").and_then(Value::as_str) {
            write!(f, " ({hint})")?;
        }
        Ok(())
    }
}
impl std::error::Error for RpcError {}

/// The core did not answer a call in time. The request reached the connection,
/// so the core may still act on it.
#[derive(Debug)]
pub struct NoReply {
    pub method: String,
    pub after: Duration,
}

impl std::fmt::Display for NoReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: no reply from core within {} s", self.method, self.after.as_secs())
    }
}
impl std::error::Error for NoReply {}

pub fn error_kind(error: &anyhow::Error) -> Option<&str> {
    error.downcast_ref::<RpcError>().and_then(RpcError::kind)
}

pub struct Core {
    /// What the core said when we connected (generation, version, methods).
    pub hello: Value,
    /// Frames for the writer thread: a core that stops reading never blocks the caller (the UI).
    writer: mpsc::Sender<Vec<u8>>,
    /// Frames handed to the writer thread so far, and frames it wrote to the core. A frame queued and not yet written
    /// is input the core has not seen (`frames_queued`, `frames_written`).
    queued: AtomicU64,
    written: Arc<AtomicU64>,
    routes: Arc<Mutex<Routes>>,
    next_id: AtomicU64,
    /// None for a core that never ran a process (`offline`, unit tests).
    child: Mutex<Option<Child>>,
    /// Closes when the connection to the core drops.
    lost: async_channel::Receiver<()>,
}

pub struct Attached {
    pub size_control: bool,
    pub channel: u32,
    pub stream: async_channel::Receiver<Stream>,
    pub terminal: Value,
}

/// A viewer's paint of a terminal (`Core::paint`) and the terminal's size in cells.
pub struct Paint {
    /// Empty when the core sent nothing before the paint ended (`PaintEnd::NoData`).
    pub bytes: Vec<u8>,
    pub cols: u16,
    pub rows: u16,
    /// How long the core took to answer the attach.
    pub attach: Duration,
    /// How long the paint then waited for the core's frames to go quiet.
    pub wait: Duration,
    pub ended: PaintEnd,
}

impl Paint {
    /// Whether the terminal shows its alternate screen, as a full-screen program's does.
    pub fn full_screen(&self) -> bool {
        let mut on = false;
        for sequence in self.bytes.split(|b| *b == 0x1b).filter_map(|s| s.strip_prefix(b"[?")) {
            let end = sequence.iter().position(|b| (0x40..=0x7e).contains(b)).unwrap_or(sequence.len());
            let (modes, rest) = sequence.split_at(end);
            if modes.split(|b| *b == b';').any(|mode| matches!(mode, b"47" | b"1047" | b"1049")) {
                match rest.first() {
                    Some(b'h') => on = true,
                    Some(b'l') => on = false,
                    _ => {}
                }
            }
        }
        on
    }
}

/// Why a paint stopped waiting for frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaintEnd {
    /// No frame for the quiet time after the last one: the usual end.
    Quiet,
    /// Frames kept coming for the busy time: the terminal never went quiet.
    Busy,
    /// No frame came at all before the limit.
    NoData,
    /// The terminal or the connection closed.
    Closed,
}

impl PaintEnd {
    pub fn as_str(self) -> &'static str {
        match self {
            PaintEnd::Quiet => "quiet",
            PaintEnd::Busy => "busy",
            PaintEnd::NoData => "no-data",
            PaintEnd::Closed => "closed",
        }
    }
}

#[derive(Debug)]
pub struct ConnectError(pub String);

impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for ConnectError {}

fn connect_error(stderr: &str) -> Option<ConnectError> {
    // hc may print notices first, such as launchd's "starting directly", so the error is a line and not the whole text.
    let error = stderr.lines().rev().find_map(|line| serde_json::from_str::<Value>(line).ok()?.get("error").cloned())?;
    let message = error.get("message")?.as_str()?;
    Some(ConnectError(match error.get("hint").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        Some(hint) => format!("{message}\n\n{hint}"),
        None => message.to_owned(),
    }))
}

fn read_hello(stdin: &mut impl Write, stdout: &mut impl BufRead) -> Result<Value> {
    stdin.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":0,\"method\":\"hello\",\"params\":{\"framed\":true}}\n")?;
    let mut line = String::new();
    stdout.read_line(&mut line)?;
    serde_json::from_str(&line).context("bad hello reply from core")
}

/// The core did not answer hello in time.
#[derive(Debug)]
pub struct HelloTimeout(pub Duration);

impl std::fmt::Display for HelloTimeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "herdr-core did not respond within {} seconds", self.0.as_secs())
    }
}
impl std::error::Error for HelloTimeout {}

#[derive(Default)]
pub struct ConnectOptions {
    /// Give up on hello after this long. `hc` through WSL can hang while the
    /// distribution starts; without a limit the caller waits as long as `hc` does.
    pub hello_timeout: Option<Duration>,
}

impl Core {
    /// Runs `command connect` (the caller builds the `hc` command, so discovery
    /// and WSL stay out of this crate), says hello in framed mode and starts
    /// the reader and writer threads.
    pub fn connect(mut command: Command, options: ConnectOptions) -> Result<Arc<Core>> {
        command.arg("connect").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = spawn::spawn(&mut command).context("cannot run `hc connect`: is herdr-core installed?")?;
        let mut stderr = child.stderr.take().unwrap();
        let (error_tx, errors) = mpsc::channel();
        std::thread::Builder::new().name("hc-stderr".into()).spawn(move || {
            let mut captured = Vec::new();
            let mut buffer = [0u8; 4096];
            while let Ok(n) = stderr.read(&mut buffer) {
                if n == 0 {
                    break;
                }
                let _ = std::io::stderr().write_all(&buffer[..n]);
                captured.extend_from_slice(&buffer[..n.min(65536 - captured.len())]);
            }
            let _ = error_tx.send(String::from_utf8_lossy(&captured).into_owned());
        })?;
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        match Self::handshake(stdout, stdin, &options) {
            Ok((reader, writer, hello)) => Self::start(reader, writer, hello, Some(child)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                if error.is::<HelloTimeout>() {
                    return Err(error);
                }
                if let Some(error) = connect_error(&errors.recv_timeout(Duration::from_secs(1)).unwrap_or_default()) {
                    return Err(error.into());
                }
                Err(error)
            }
        }
    }

    /// Speaks the framed protocol over a connection that is already open,
    /// such as a socket the caller bridged to `hc connect` on another machine.
    pub fn connect_stream(reader: impl Read + Send + 'static, writer: impl Write + Send + 'static, options: ConnectOptions) -> Result<Arc<Core>> {
        let (reader, writer, hello) = Self::handshake(reader, writer, &options)?;
        Self::start(reader, writer, hello, None)
    }

    fn handshake<R: Read + Send + 'static, W: Write + Send + 'static>(reader: R, mut writer: W, options: &ConnectOptions) -> Result<(BufReader<R>, W, Value)> {
        let mut reader = BufReader::new(reader);
        let (reader, writer, hello) = if let Some(timeout) = options.hello_timeout {
            let (send, receive) = mpsc::channel();
            std::thread::Builder::new().name("hc-hello".into()).spawn(move || {
                let result = read_hello(&mut writer, &mut reader).map(|hello| (reader, writer, hello));
                let _ = send.send(result);
            })?;
            match receive.recv_timeout(timeout) {
                Ok(result) => result?,
                Err(mpsc::RecvTimeoutError::Timeout) => return Err(HelloTimeout(timeout).into()),
                Err(error) => return Err(error.into()),
            }
        } else {
            let hello = read_hello(&mut writer, &mut reader)?;
            (reader, writer, hello)
        };
        if let Some(err) = hello.get("error") {
            bail!("core refused hello: {err}");
        }
        Ok((reader, writer, hello))
    }

    fn start<R: Read + Send + 'static, W: Write + Send + 'static>(mut reader: BufReader<R>, mut stdin: W, hello: Value, child: Option<Child>) -> Result<Arc<Core>> {
        let (writer, frames) = mpsc::channel::<Vec<u8>>();
        let written = Arc::new(AtomicU64::new(0));
        let wrote = written.clone();
        std::thread::Builder::new().name("hc-writer".into()).spawn(move || {
            while let Ok(frame) = frames.recv() {
                if stdin.write_all(&frame).is_err() {
                    break;
                }
                wrote.fetch_add(1, Ordering::Release);
            }
        })?;

        let routes = Arc::new(Mutex::new(Routes::default()));
        let (lost_tx, lost) = async_channel::bounded::<()>(1);
        let core = Arc::new(Core {
            hello: hello.get("result").cloned().unwrap_or(Value::Null),
            writer,
            queued: AtomicU64::new(0),
            written,
            routes: routes.clone(),
            next_id: AtomicU64::new(1),
            child: Mutex::new(child),
            lost,
        });
        std::thread::Builder::new().name("hc-reader".into()).spawn(move || {
            let _lost_tx = lost_tx;
            while let Some((channel, kind, payload)) = read_frame(&mut reader) {
                let mut r = routes.lock().unwrap();
                if channel == 0 {
                    let Ok(msg) = serde_json::from_slice::<Value>(&payload) else { continue };
                    let Some(id) = msg.get("id").and_then(Value::as_u64) else { continue };
                    if let Some(tx) = r.replies.remove(&id) {
                        let _ = tx.send(match msg.get("error") {
                            Some(e) => Err(e.clone()),
                            None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                        });
                    }
                    continue;
                }
                let item = match kind {
                    DATA => Stream::Data(payload),
                    SIZE_CONTROL if let [c0, c1, r0, r1, flags] = payload.as_slice() => {
                        Stream::SizeControl { cols: u16::from_le_bytes([*c0, *c1]), rows: u16::from_le_bytes([*r0, *r1]), leads: flags & 1 != 0 }
                    }
                    CLOSE => Stream::Closed(serde_json::from_slice(&payload).unwrap_or(Value::Null)),
                    _ => continue,
                };
                let closing = matches!(item, Stream::Closed(_));
                match r.streams.get(&channel) {
                    Some(tx) => {
                        let _ = tx.try_send(item);
                    }
                    None => r.early.entry(channel).or_default().push(item),
                }
                if closing {
                    r.automatic_input.remove(&channel);
                    r.streams.remove(&channel);
                }
            }
            // The core went away: tell every pane, and fail calls still waiting.
            let mut r = routes.lock().unwrap();
            r.closed = true;
            r.automatic_input.clear();
            for (_, tx) in r.streams.drain() {
                let _ = tx.try_send(Stream::Lost);
            }
            for (_, tx) in r.replies.drain() {
                let _ = tx.send(Err(json!({"message": "lost the core"})));
            }
        })?;
        Ok(core)
    }

    /// Resolves once the connection to the core is gone.
    pub async fn closed(&self) {
        let _ = self.lost.recv().await;
    }

    /// True once the connection to the core dropped: every call fails, so connect again.
    pub fn is_closed(&self) -> bool {
        self.routes.lock().unwrap().closed
    }

    /// Queues a frame for the core and answers its number on this connection (`frames_written`).
    pub fn send(&self, channel: u32, kind: u8, payload: &[u8]) -> u64 {
        let frame = self.queued.fetch_add(1, Ordering::AcqRel) + 1;
        let _ = self.writer.send(encode(channel, kind, payload));
        frame
    }

    /// How many frames the writer has written to the core, as a counter to read later: frame `n` reached the core
    /// once it is `n` or more. A counter, not the `Core`, so a reader on another thread never keeps the connection.
    pub fn frames_written(&self) -> Arc<AtomicU64> {
        self.written.clone()
    }

    pub fn call(&self, method: &str, params: Value) -> Result<Value> {
        self.call_timeout(method, params, Duration::from_secs(10))
    }

    pub fn call_timeout(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        {
            let mut routes = self.routes.lock().unwrap();
            if routes.closed {
                bail!("{method}: lost the core");
            }
            routes.replies.insert(id, tx);
        }
        let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        self.send(0, DATA, req.to_string().as_bytes());
        match rx.recv_timeout(timeout) {
            Ok(Ok(mut reply)) => {
                crate::startup::in_reply(&mut reply);
                Ok(reply)
            }
            Ok(Err(e)) => Err(anyhow::Error::new(RpcError(e)).context(method.to_owned())),
            Err(_) => {
                self.routes.lock().unwrap().replies.remove(&id);
                Err(NoReply { method: method.to_owned(), after: timeout }.into())
            }
        }
    }

    /// Starts a terminal, here or on another machine (`spec.on`). Returns its address.
    pub fn run(&self, spec: &RunSpec) -> Result<String> {
        let r = self.call("terminal.run", spec.params())?;
        r.get("address").and_then(Value::as_str).map(str::to_owned).ok_or_else(|| anyhow!("terminal.run returned no address: {r}"))
    }

    /// The live terminals (all of them with `all`) that carry every label in `labels`.
    pub fn list(&self, labels: &Labels, all: bool) -> Result<Vec<Terminal>> {
        let result = self.call("terminal.list", json!({"labels": labels, "all": all}))?;
        typed("terminal.list", result["terminals"].clone())
    }

    /// The screen plus `lines` of history above it, as text.
    pub fn read(&self, terminal: &str, lines: usize) -> Result<ReadResult> {
        typed("terminal.read", self.call("terminal.read", json!({"terminal": terminal, "lines": lines}))?)
    }

    /// Pastes `text` and presses enter. With `options.wait` the call lasts as long as
    /// the core waits for the turn (`options.timeout`, else 180 s) plus 10 s. Without
    /// it, 60 s: the core holds a send while a person's unsent draft is in the box.
    /// The core answers one connection's calls in order, so a send that can be held
    /// belongs on a connection of its own.
    pub fn send_text(&self, terminal: &str, text: &str, options: &SendOptions) -> Result<SendResult> {
        let mut params = serde_json::to_value(options)?;
        params["terminal"] = terminal.into();
        params["text"] = text.into();
        let timeout = if options.wait { Duration::from_secs_f64(options.timeout.unwrap_or(180.0).clamp(0.0, 86_400.0)) + Duration::from_secs(10) } else { Duration::from_secs(60) };
        typed("terminal.send", self.call_timeout("terminal.send", params, timeout)?)
    }

    pub fn keys(&self, terminal: &str, keys: &[&str]) -> Result<KeysResult> {
        typed("terminal.keys", self.call("terminal.keys", json!({"terminal": terminal, "keys": keys}))?)
    }

    pub fn kill(&self, terminal: &str) -> Result<()> {
        self.call("terminal.kill", json!({"terminal": terminal})).map(drop)
    }

    /// Subscribes to the terminals `filter` matches. The first `Watch::next` yields their snapshot.
    pub fn watch(self: &Arc<Self>, filter: &Filter) -> Result<Watch> {
        let mut params = json!({});
        if !filter.labels.is_empty() {
            params["labels"] = json!(filter.labels);
        }
        if let Some(terminal) = &filter.terminal {
            params["terminal"] = terminal.as_str().into();
        }
        let (channel, stream, result) = self.subscribe_with(params)?;
        Watch::new(self.clone(), channel, stream, &result)
    }

    /// One subscription includes local and forwarded remote events.
    /// The event stream, and its snapshot (`seq`, `terminals`) to apply it to.
    pub fn subscribe(&self) -> Result<(u32, async_channel::Receiver<Stream>, Value)> {
        self.subscribe_with(json!({}))
    }

    /// `events.subscribe` with filter parameters (such as `labels`).
    pub fn subscribe_with(&self, params: Value) -> Result<(u32, async_channel::Receiver<Stream>, Value)> {
        let result = self.call("events.subscribe", params)?;
        let channel = result["channel"].as_u64().ok_or_else(|| anyhow!("subscription returned no channel"))? as u32;
        let (tx, rx) = async_channel::unbounded();
        let mut r = self.routes.lock().unwrap();
        for item in r.early.remove(&channel).unwrap_or_default() {
            let _ = tx.try_send(item);
        }
        r.streams.insert(channel, tx);
        drop(r);
        self.credit(channel, 1024 * 1024);
        Ok((channel, rx, result))
    }

    pub fn supports_size_control(&self) -> bool {
        self.hello["features"].as_array().is_some_and(|features| features.iter().any(|f| f == "size_control"))
    }

    pub fn attach(&self, terminal: &str, cols: u16, rows: u16, display: Value, resumed: bool) -> Result<Attached> {
        let size_control = self.supports_size_control();
        let mut params = json!({"terminal": terminal, "cols": cols, "rows": rows, "history": 2000, "display": display});
        if size_control {
            params["size_control"] = true.into();
            params["resumed"] = resumed.into();
        }
        let channel_of = |result: &Value| result["channel"].as_u64().map(|ch| ch as u32).ok_or_else(|| anyhow!("attach returned no channel"));
        let mut result = self.call("terminal.attach", params.clone())?;
        let mut channel = channel_of(&result)?;
        if size_control && resumed && result["size_control"] != true {
            // The fallback paint may use another viewer's grid. Claim before
            // replay and keep a viewer attached while making the switch.
            params["resumed"] = false.into();
            params["size_control"] = false.into();
            let active = self.call("terminal.attach", params.clone());
            self.detach(channel);
            result = active?;
            channel = channel_of(&result)?;
        }
        let automatic_input = self.hello["features"].as_array().is_some_and(|features| features.iter().any(|f| f == "automatic_input")) && result["automatic_input"] == true;
        let stream = self.route(channel, automatic_input);
        Ok(Attached { channel, stream, terminal: result["terminal"].clone(), size_control: params["size_control"] == true && result["size_control"] == true })
    }

    /// Starts delivering `channel`'s frames, including any that arrived before the attach answered.
    fn route(&self, channel: u32, automatic_input: bool) -> async_channel::Receiver<Stream> {
        let (tx, rx) = async_channel::unbounded();
        let mut r = self.routes.lock().unwrap();
        let mut closed = r.closed;
        for item in r.early.remove(&channel).unwrap_or_default() {
            closed |= matches!(item, Stream::Closed(_));
            let _ = tx.try_send(item);
        }
        if !closed {
            r.streams.insert(channel, tx);
            if automatic_input {
                r.automatic_input.insert(channel);
            }
        }
        rx
    }

    /// The terminal's screen as a viewer would paint it, escape sequences and all,
    /// from a watch-only attach: it never types, resizes or takes the terminal from
    /// its viewers. The core sends the paint at once; it ends when the stream has
    /// been quiet for `quiet`, or at `limit`. Output the program prints meanwhile is
    /// part of it, as it would be on a viewer's screen. A program that never pauses
    /// for `quiet` (a spinner, a streamed answer) ends the paint `busy` after its
    /// first frame: the frames after the paint only redraw it. A paint that got no
    /// frame before `limit` comes back empty, with `PaintEnd::NoData`.
    pub fn paint(&self, terminal: &str, quiet: Duration, busy: Duration, limit: Duration) -> Result<Paint> {
        let asked = std::time::Instant::now();
        let result = self.call("terminal.attach", json!({"terminal": terminal, "cols": 80, "rows": 24, "observe": true}))?;
        let attach = asked.elapsed();
        let channel = result["channel"].as_u64().map(|ch| ch as u32).ok_or_else(|| anyhow!("attach returned no channel"))?;
        let size = |key: &str| result["terminal"][key].as_u64().and_then(|n| u16::try_from(n).ok());
        let stream = self.route(channel, false);
        let started = std::time::Instant::now();
        let mut first_data: Option<std::time::Instant> = None;
        let mut last_data = None;
        let mut bytes = Vec::new();
        let ended = loop {
            match stream.try_recv() {
                Ok(Stream::Data(data)) => {
                    self.credit(channel, data.len());
                    bytes.extend(data);
                    let now = std::time::Instant::now();
                    first_data.get_or_insert(now);
                    last_data = Some(now);
                    // A core that sends faster than this loop reads never leaves the channel empty: the busy end must
                    // still come.
                    if first_data.is_some_and(|at| at.elapsed() >= busy) || started.elapsed() >= limit {
                        break PaintEnd::Busy;
                    }
                }
                Ok(Stream::SizeControl { .. }) => {}
                Ok(Stream::Closed(_) | Stream::Lost) | Err(async_channel::TryRecvError::Closed) => break PaintEnd::Closed,
                Err(async_channel::TryRecvError::Empty) => {
                    if last_data.is_some_and(|at| at.elapsed() >= quiet) {
                        break PaintEnd::Quiet;
                    }
                    if first_data.is_some_and(|at| at.elapsed() >= busy) {
                        break PaintEnd::Busy;
                    }
                    if started.elapsed() >= limit {
                        break if last_data.is_some() { PaintEnd::Busy } else { PaintEnd::NoData };
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        };
        let wait = started.elapsed();
        if ended != PaintEnd::Closed {
            self.detach(channel);
        }
        match (size("cols"), size("rows")) {
            (Some(cols), Some(rows)) => Ok(Paint { bytes, cols, rows, attach, wait, ended }),
            _ => bail!("terminal.attach returned no size for {terminal}"),
        }
    }

    /// Whether replies on `channel` go out as automatic input rather than typing.
    pub fn automatic_input_enabled(&self, channel: u32) -> bool {
        self.routes.lock().unwrap().automatic_input.contains(&channel)
    }

    /// Types `bytes` into `channel`. Answers the frame's number (`send`), None for no bytes.
    pub fn input(&self, channel: u32, bytes: &[u8]) -> Option<u64> {
        (!bytes.is_empty()).then(|| self.send(channel, DATA, bytes))
    }

    /// Terminal-engine replies are not typing. Older paths require legacy DATA.
    pub fn automatic_input(&self, channel: u32, bytes: &[u8]) {
        if !bytes.is_empty() {
            let kind = if self.automatic_input_enabled(channel) { AUTOMATIC_INPUT } else { DATA };
            self.send(channel, kind, bytes);
        }
    }

    pub fn credit(&self, channel: u32, n: usize) {
        self.send(channel, CREDIT, &(n as u32).to_le_bytes());
    }

    pub fn resize(&self, channel: u32, cols: u16, rows: u16) {
        let mut p = cols.to_le_bytes().to_vec();
        p.extend(rows.to_le_bytes());
        self.send(channel, RESIZE, &p);
    }

    /// This viewer's display facts changed (colors, cell size): the core
    /// answers the program's queries with them.
    pub fn facts(&self, channel: u32, display: &Value) {
        self.send(channel, FACTS, display.to_string().as_bytes());
    }

    pub fn focus(&self, channel: u32, focused: bool) {
        self.send(channel, FOCUS, &[focused as u8]);
    }

    pub fn detach(&self, channel: u32) {
        let mut routes = self.routes.lock().unwrap();
        if let Some(stream) = routes.streams.get(&channel) {
            stream.close();
        } else if !routes.closed && !routes.early.remove(&channel).is_some_and(|items| items.iter().any(|item| matches!(item, Stream::Closed(_)))) {
            // Discard frames already on the wire until CLOSE acknowledges the detach.
            let (discard, _) = async_channel::bounded(1);
            routes.streams.insert(channel, discard);
        }
        routes.automatic_input.remove(&channel);
        drop(routes);
        self.send(channel, CLOSE, &[]);
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        if let Ok(mut child) = self.child.lock()
            && let Some(child) = child.as_mut()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Core {
    /// A core with no process behind it. Frames the core would receive go to
    /// the returned channel.
    pub(crate) fn for_test(hello: Value) -> (Core, mpsc::Receiver<Vec<u8>>) {
        let (writer, frames) = mpsc::channel();
        let (lost_tx, lost) = async_channel::bounded(1);
        // A dropped sender would report the loss of the core.
        std::mem::forget(lost_tx);
        let core = Core {
            hello,
            writer,
            queued: AtomicU64::new(0),
            written: Arc::new(AtomicU64::new(0)),
            routes: Arc::new(Mutex::new(Routes::default())),
            next_id: AtomicU64::new(1),
            child: Mutex::new(None),
            lost,
        };
        (core, frames)
    }

    /// A core whose calls `answer` replies to (method, params; Err is the core's
    /// error object), for app tests that check what reaches the core. Frames
    /// that are not calls, such as terminal input, are dropped.
    pub fn scripted(answer: impl Fn(&str, &Value) -> Result<Value, Value> + Send + 'static) -> Arc<Core> {
        let (core, frames) = Core::for_test(Value::Null);
        let routes = core.routes.clone();
        std::thread::spawn(move || {
            for frame in frames {
                let Ok(request) = serde_json::from_slice::<Value>(&frame[crate::frame::HEADER..]) else { continue };
                let (Some(id), Some(method)) = (request["id"].as_u64(), request["method"].as_str()) else { continue };
                let reply = answer(method, &request["params"]);
                if let Some(tx) = routes.lock().unwrap().replies.remove(&id) {
                    let _ = tx.send(reply);
                }
            }
        });
        Arc::new(core)
    }

    /// A core that is never there, for tests that open the window: every call
    /// fails at once, and it never reports the loss (so nothing reconnects).
    pub fn offline() -> Arc<Core> {
        let (core, frames) = Core::for_test(Value::Null);
        std::mem::forget(frames);
        core.routes.lock().unwrap().closed = true;
        Arc::new(core)
    }
}

#[cfg(test)]
impl Core {
    /// Answers the next request that reaches the core with `result`. Returns the
    /// request and the frames channel again.
    pub(crate) fn answer_next(self: &Arc<Self>, frames: mpsc::Receiver<Vec<u8>>, result: Value) -> std::thread::JoinHandle<(Value, mpsc::Receiver<Vec<u8>>)> {
        let core = self.clone();
        std::thread::spawn(move || {
            let frame = frames.recv_timeout(Duration::from_secs(5)).unwrap();
            let request: Value = serde_json::from_slice(&frame[crate::frame::HEADER..]).unwrap();
            let id = request["id"].as_u64().unwrap();
            core.routes.lock().unwrap().replies.remove(&id).unwrap().send(Ok(result)).unwrap();
            (request, frames)
        })
    }

    /// Delivers `item` on a subscribed channel as the reader thread would.
    pub(crate) fn deliver(&self, channel: u32, item: Stream) {
        self.routes.lock().unwrap().streams.get(&channel).unwrap().try_send(item).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::HEADER;

    #[test]
    fn startup_errors_keep_the_cores_message_and_recovery_hint() {
        let stderr = json!({"error": {
            "kind": "unavailable", "message": "the core pipe cannot be accessed",
            "hint": "stop it with hc server stop in an elevated terminal"
        }})
        .to_string();
        assert_eq!(connect_error(&stderr).unwrap().to_string(), "the core pipe cannot be accessed\n\nstop it with hc server stop in an elevated terminal");
        let after_a_notice = format!("hc: launchd startup failed; starting directly\n{stderr}\n");
        assert_eq!(connect_error(&after_a_notice).unwrap().to_string(), connect_error(&stderr).unwrap().to_string());
        assert!(connect_error("not JSON").is_none());
    }

    #[test]
    fn a_paint_says_whether_the_terminal_shows_a_full_screen_program() {
        let paint = |bytes: &[u8]| Paint { bytes: bytes.to_vec(), cols: 80, rows: 24, attach: Duration::ZERO, wait: Duration::ZERO, ended: PaintEnd::Quiet }.full_screen();
        assert!(paint(b"\x1b[!p\x1b[?1049l\x1b[?1049h\x1b[2Jhi"), "the last switch counts");
        assert!(paint(b"\x1b[?1000;1049h"));
        assert!(!paint(b"\x1b[?1049h\x1b[?1049l$ ls"));
        assert!(!paint(b"\x1b[?2026h?1049h plain text\x1b[?25h"));
        assert!(!paint(b""));
    }

    #[test]
    fn a_call_with_no_reply_says_so_with_a_typed_error() {
        let (core, _frames) = Core::for_test(Value::Null);
        let error = core.call_timeout("terminal.send", json!({}), Duration::from_millis(10)).unwrap_err();
        assert!(error.is::<NoReply>(), "{error:#}");
        assert!(error.to_string().contains("no reply from core"), "{error:#}");
        assert!(core.routes.lock().unwrap().replies.is_empty());
    }

    #[test]
    fn calls_after_disconnect_fail_without_waiting_for_a_reply() {
        let (core, _frames) = Core::for_test(Value::Null);
        core.routes.lock().unwrap().closed = true;
        assert!(core.is_closed());
        let start = std::time::Instant::now();
        assert!(core.call("doc.get", json!({"name":"ktrlr"})).unwrap_err().to_string().contains("lost the core"));
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(core.routes.lock().unwrap().replies.is_empty());
    }

    #[test]
    fn run_sends_initial_size_and_display_together() {
        let (core, frames) = Core::for_test(Value::Null);
        let routes = core.routes.clone();
        let display = json!({"fg": "#25272c", "bg": "#ffffff", "cursor": "#25272c", "cell": [9, 18]});
        let expected = display.clone();
        let peer = std::thread::spawn(move || {
            let frame = frames.recv().unwrap();
            let request: Value = serde_json::from_slice(&frame[HEADER..]).unwrap();
            assert_eq!(request["method"], "terminal.run");
            assert_eq!(request["params"]["size"], json!({"cols": 80, "rows": 24}));
            assert_eq!(request["params"]["display"], expected);
            routes.lock().unwrap().replies.remove(&request["id"].as_u64().unwrap()).unwrap().send(Ok(json!({"address": "t1"}))).unwrap();
        });
        let mut spec = RunSpec::new(vec![]);
        spec.size = Some((80, 24));
        spec.display = display;
        assert_eq!(core.run(&spec).unwrap(), "t1");
        peer.join().unwrap();
    }

    #[test]
    fn an_older_relay_path_gets_an_active_attach_before_its_paint_is_drawn() {
        let (core, frames) = Core::for_test(json!({"features": ["size_control"]}));
        let routes = core.routes.clone();
        let peer = std::thread::spawn(move || {
            let request = || {
                let frame = frames.recv_timeout(Duration::from_secs(1)).unwrap();
                serde_json::from_slice::<Value>(&frame[HEADER..]).unwrap()
            };
            let first = request();
            assert_eq!(first["params"]["resumed"], true);
            assert_eq!(first["params"]["size_control"], true);
            let reply = |request: Value, channel, paint: &[u8]| {
                let mut routes = routes.lock().unwrap();
                routes.early.insert(channel, vec![Stream::Data(paint.to_vec())]);
                routes.replies.remove(&request["id"].as_u64().unwrap()).unwrap().send(Ok(json!({"channel": channel, "size_control": false}))).unwrap();
            };
            reply(first, 7, b"wrong grid");
            let second = request();
            assert_eq!(second["params"]["resumed"], false);
            assert_eq!(second["params"]["size_control"], false);
            assert_eq!(second["params"]["cols"], 120);
            assert_eq!(second["params"]["rows"], 40);
            reply(second, 8, b"fitted grid");
            assert_eq!(frames.recv_timeout(Duration::from_secs(1)).unwrap(), encode(7, CLOSE, &[]));
        });
        let attached = core.attach("older/t1", 120, 40, json!({}), true).unwrap();
        assert!(!attached.size_control);
        assert_eq!(attached.channel, 8);
        assert!(matches!(attached.stream.try_recv(), Ok(Stream::Data(bytes)) if bytes == b"fitted grid"));
        peer.join().unwrap();
    }

    #[test]
    fn replies_are_tagged_only_on_capable_attach_channels() {
        let (core, frames) = Core::for_test(Value::Null);
        core.routes.lock().unwrap().automatic_input.insert(7);
        core.automatic_input(7, b"\x1b");
        core.automatic_input(7, b"[48;24;80t");
        core.input(7, b"x");
        core.automatic_input(8, b"old core reply");
        core.automatic_input(7, b"");
        let sent: Vec<_> = frames.try_iter().map(|frame| (frame[4], frame[HEADER..].to_vec())).collect();
        assert_eq!(sent, vec![(AUTOMATIC_INPUT, b"\x1b".to_vec()), (AUTOMATIC_INPUT, b"[48;24;80t".to_vec()), (DATA, b"x".to_vec()), (DATA, b"old core reply".to_vec()),]);
    }

    #[test]
    fn a_subscription_filter_goes_to_the_core() {
        let (core, frames) = Core::for_test(Value::Null);
        let routes = core.routes.clone();
        let peer = std::thread::spawn(move || {
            let frame = frames.recv().unwrap();
            let request: Value = serde_json::from_slice(&frame[HEADER..]).unwrap();
            assert_eq!(request["method"], "events.subscribe");
            assert_eq!(request["params"], json!({"labels": {"a": "b"}}));
            routes.lock().unwrap().replies.remove(&request["id"].as_u64().unwrap()).unwrap().send(Ok(json!({"channel": 3, "seq": 0, "terminals": []}))).unwrap();
        });
        let (channel, _stream, snapshot) = core.subscribe_with(json!({"labels": {"a": "b"}})).unwrap();
        assert_eq!(channel, 3);
        assert_eq!(snapshot["seq"], 0);
        peer.join().unwrap();
    }

    #[test]
    fn connect_stream_says_hello_and_routes_framed_calls_over_any_stream() {
        let (core_reads, mut peer_writes) = std::io::pipe().unwrap();
        let (peer_reads, core_writes) = std::io::pipe().unwrap();
        let peer = std::thread::spawn(move || {
            let mut input = BufReader::new(peer_reads);
            let mut hello = String::new();
            input.read_line(&mut hello).unwrap();
            let hello: Value = serde_json::from_str(&hello).unwrap();
            assert_eq!(hello["method"], "hello");
            assert_eq!(hello["params"]["framed"], true);
            peer_writes.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":0,\"result\":{\"features\":[\"size_control\"]}}\n").unwrap();
            let (channel, kind, payload) = read_frame(&mut input).unwrap();
            assert_eq!((channel, kind), (0, DATA));
            let request: Value = serde_json::from_slice(&payload).unwrap();
            assert_eq!(request["method"], "terminal.list");
            let reply = json!({"jsonrpc": "2.0", "id": request["id"], "result": {"terminals": []}});
            peer_writes.write_all(&encode(0, DATA, reply.to_string().as_bytes())).unwrap();
        });
        let core = Core::connect_stream(core_reads, core_writes, ConnectOptions { hello_timeout: Some(Duration::from_secs(30)) }).unwrap();
        assert!(core.supports_size_control());
        assert!(core.list(&Labels::default(), false).unwrap().is_empty());
        peer.join().unwrap();
    }
}
