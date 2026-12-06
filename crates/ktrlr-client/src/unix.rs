use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader};
use std::os::fd::AsRawFd;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use ktrlr_proto::{
    ErrorKind, GENERATION, HelloParams, HelloResult, Message, Paths, RpcError, SubscribeParams,
    SubscribeResult, Topic, held_reply, read_line, request, write_line,
};
use serde_json::{Value, json};

use crate::{Connected, Launcher, Notice, replaces};

const START_TIMEOUT: Duration = Duration::from_secs(15);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(10);
/// Long enough for any op, and four daemon heartbeats; short enough that a
/// stuck daemon fails the call or the subscription.
const READ_TIMEOUT: Duration = Duration::from_secs(60);
const LOG_LIMIT: u64 = 10 << 20;

fn unavailable(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Unavailable, message)
}

fn io_error(e: io::Error) -> RpcError {
    unavailable(format!("daemon connection failed: {e}"))
}

pub struct Client {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
    next_id: u64,
    hello: Option<HelloResult>,
}

impl Client {
    fn new(stream: UnixStream) -> Result<Self, RpcError> {
        stream
            .set_read_timeout(Some(READ_TIMEOUT))
            .map_err(io_error)?;
        let writer = stream.try_clone().map_err(io_error)?;
        Ok(Client {
            reader: BufReader::new(stream),
            writer,
            next_id: 1,
            hello: None,
        })
    }

    fn greet(&mut self, client: &str, caller: Option<String>, token: Option<String>) -> Result<(), RpcError> {
        let params = HelloParams {
            generation: Some(GENERATION),
            client: Some(client.to_string()),
            caller,
            token,
        };
        let result = self.call(
            "hello",
            serde_json::to_value(params).expect("hello params serialize"),
        )?;
        self.hello = Some(
            serde_json::from_value(result)
                .map_err(|e| unavailable(format!("bad hello reply: {e}")))?,
        );
        Ok(())
    }

    /// The daemon's `hello` reply.
    pub fn hello(&self) -> &HelloResult {
        self.hello
            .as_ref()
            .expect("a client is greeted before it is handed out")
    }

    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
        let id = self.next_id;
        self.next_id += 1;
        let held = held_reply(method, &params);
        if let Some(held) = held {
            self.reader.get_ref().set_read_timeout(Some(READ_TIMEOUT + held)).map_err(io_error)?;
        }
        write_line(&mut self.writer, &request(json!(id), method, params)).map_err(io_error)?;
        let answer = loop {
            match self.read() {
                Ok(Message::Response { id: reply_id, result }) if reply_id == json!(id) => break result,
                Ok(_) => {}
                Err(e) => break Err(e),
            }
        };
        if held.is_some() {
            self.reader.get_ref().set_read_timeout(Some(READ_TIMEOUT)).map_err(io_error)?;
        }
        answer
    }

    fn read(&mut self) -> Result<Message, RpcError> {
        let mut line = Vec::new();
        if !read_line(&mut self.reader, &mut line).map_err(io_error)? {
            return Err(unavailable("the daemon closed the connection"));
        }
        let text = std::str::from_utf8(&line)
            .map_err(|e| unavailable(format!("daemon sent invalid UTF-8: {e}")))?;
        Message::parse(text)
    }

    /// Turns this connection into an event stream. Empty `topics` means every
    /// topic. The reply holds the snapshot and the seq that events follow.
    pub fn subscribe(mut self, topics: Vec<Topic>) -> Result<(SubscribeResult, Events), RpcError> {
        let reply = self.call(
            "events.subscribe",
            serde_json::to_value(SubscribeParams { topics }).expect("subscribe params serialize"),
        )?;
        let reply = serde_json::from_value(reply)
            .map_err(|e| unavailable(format!("bad subscribe reply: {e}")))?;
        Ok((reply, Events { client: self }))
    }

    /// The connection for a byte relay. The read timeout is cleared because a
    /// relay waits on the daemon for as long as the caller does.
    pub fn into_stream(self) -> UnixStream {
        let stream = self.writer;
        let _ = stream.set_read_timeout(None);
        stream
    }
}

/// The notifications after `events.subscribe`.
pub struct Events {
    client: Client,
}

impl Events {
    /// Blocks for the next notification. Fails with `unavailable` when the
    /// daemon goes away or sends nothing, not even a heartbeat, for a minute.
    pub fn next(&mut self) -> Result<Notice, RpcError> {
        loop {
            let Message::Notification { method, params } = self.client.read()? else {
                continue;
            };
            let parsed = match method.as_str() {
                "event" => serde_json::from_value(params).map(Notice::Event),
                "missed" => serde_json::from_value(params).map(Notice::Missed),
                "snapshot" => serde_json::from_value(params).map(Notice::Snapshot),
                "heartbeat" => Ok(Notice::Heartbeat),
                _ => continue,
            };
            return parsed.map_err(|e| unavailable(format!("bad {method} notification: {e}")));
        }
    }

    /// A handle that ends the stream from another thread: shutting it down
    /// makes a blocked [`Events::next`] return.
    pub fn closer(&self) -> Result<UnixStream, RpcError> {
        self.client.writer.try_clone().map_err(io_error)
    }
}

/// Connects to the daemon and sends `hello` as `client`. With a `launcher`
/// it starts the daemon when none answers and replaces one older than this
/// build. A newer daemon is kept: it may serve clients that need it, and it
/// speaks this build's protocol as long as `hello` accepted the generation.
pub fn connect(
    paths: &Paths,
    launcher: Option<&Launcher>,
    client: &str,
    caller: Option<String>,
    token: Option<String>,
) -> Result<(Client, Connected), RpcError> {
    let (mut conn, started) = greeted(paths, launcher, client, caller.clone(), token.clone())?;
    let mut connected = Connected {
        version: conn.hello().version.clone(),
        started,
        replaced: None,
    };
    if launcher.is_some() && replaces(&connected.version) {
        let old = connected.version.clone();
        let pid = daemon_pid(&mut conn);
        let _ = conn.call("daemon.stop", json!({}));
        drop(conn);
        wait_until_stopped(paths, pid, STOP_TIMEOUT)?;
        let (again, started) = greeted(paths, launcher, client, caller, token)?;
        conn = again;
        connected = Connected {
            version: conn.hello().version.clone(),
            started,
            replaced: Some(old),
        };
    }
    Ok((conn, connected))
}

/// Like [`connect`], but never starts or replaces a daemon.
pub fn connect_existing(paths: &Paths, client: &str) -> Result<Client, RpcError> {
    greeted(paths, None, client, None, None).map(|(client, _)| client)
}

/// Connects without `hello`, starting the daemon when absent and replacing one
/// older than this build, as [`connect`] does. The remote end of a relay speaks
/// the protocol itself, so the check uses a connection of its own. A hub that
/// installed a newer ktrl on a machine reaches that build, not the daemon an
/// older ktrl left running there (t-yelit0h4). When the check cannot greet the
/// daemon (another generation), the relay still connects, so the hub's own
/// `hello` names the problem.
pub fn connect_raw(paths: &Paths, launcher: &Launcher) -> Result<UnixStream, RpcError> {
    if let Ok((conn, _)) = connect(paths, Some(launcher), "ktrl daemon stdio", None, None) {
        drop(conn);
    }
    stream_to(paths, Some(launcher)).map(|(stream, _)| stream)
}

/// Stops the running daemon and waits for it to go. `false` means none was running.
pub fn stop(paths: &Paths, client: &str) -> Result<bool, RpcError> {
    let mut conn = match connect_existing(paths, client) {
        Ok(conn) => conn,
        Err(e) if e.kind() == ErrorKind::Unavailable => return Ok(false),
        Err(e) => return Err(e),
    };
    let pid = daemon_pid(&mut conn);
    conn.call("daemon.stop", json!({}))?;
    drop(conn);
    wait_until_stopped(paths, pid, STOP_TIMEOUT)?;
    Ok(true)
}

fn greeted(
    paths: &Paths,
    launcher: Option<&Launcher>,
    client: &str,
    caller: Option<String>,
    token: Option<String>,
) -> Result<(Client, bool), RpcError> {
    let (stream, started) = stream_to(paths, launcher)?;
    let mut conn = Client::new(stream)?;
    conn.greet(client, caller, token)?;
    Ok((conn, started))
}

fn stream_to(paths: &Paths, launcher: Option<&Launcher>) -> Result<(UnixStream, bool), RpcError> {
    match UnixStream::connect(&paths.socket) {
        Ok(stream) => return Ok((stream, false)),
        Err(e) if is_absent(&e) => {}
        Err(e) => return Err(io_error(e)),
    }
    let Some(launcher) = launcher else {
        return Err(unavailable(format!(
            "no ktrl daemon answers on {}",
            paths.socket.display()
        ))
        .hint("any ktrl op starts one"));
    };
    start_daemon(paths, launcher)
}

fn is_absent(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

/// Serialises starters on `start.lock`, so clients that race spawn one
/// daemon. `true` means this call spawned it.
fn start_daemon(paths: &Paths, launcher: &Launcher) -> Result<(UnixStream, bool), RpcError> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&paths.run_dir)
        .map_err(|e| unavailable(format!("cannot create {}: {e}", paths.run_dir.display())))?;
    let lock_path = paths.run_dir.join("start.lock");
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(|e| unavailable(format!("cannot open {}: {e}", lock_path.display())))?;
    flock(&lock, libc::LOCK_EX)
        .map_err(|e| unavailable(format!("cannot lock {}: {e}", lock_path.display())))?;

    // Another starter may have finished while this one waited for the lock.
    if let Ok(stream) = UnixStream::connect(&paths.socket) {
        return Ok((stream, false));
    }
    let mut child = spawn_daemon(paths, launcher)?;
    let deadline = Instant::now() + START_TIMEOUT;
    let log_hint = format!("see {}", paths.log().display());
    loop {
        match UnixStream::connect(&paths.socket) {
            Ok(stream) => return Ok((stream, true)),
            Err(e) if !is_absent(&e) => return Err(io_error(e)),
            Err(_) => {}
        }
        // A daemon that exits at once (bad socket path, lock held) will never
        // answer; report it now instead of after the full timeout.
        if let Ok(Some(status)) = child.try_wait() {
            return Err(
                unavailable(format!("the ktrl daemon exited at start ({status})")).hint(log_hint),
            );
        }
        if Instant::now() >= deadline {
            return Err(unavailable(format!(
                "the ktrl daemon did not answer within {}s",
                START_TIMEOUT.as_secs()
            ))
            .hint(log_hint));
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

fn spawn_daemon(paths: &Paths, launcher: &Launcher) -> Result<Child, RpcError> {
    let log = open_log(paths)
        .map_err(|e| unavailable(format!("cannot open {}: {e}", paths.log().display())))?;
    let mut command = Command::new(&launcher.exe);
    command
        .args(["daemon", "run"])
        // The daemon resolves its own paths; these keep it on the ones this
        // client resolved, whatever the caller's environment says.
        .env("KTRLR_APP_HOME", &paths.config_home)
        .env("KTRLR_DATA_HOME", &paths.data_home)
        .env("KTRLR_SOCKET", &paths.socket)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);
    if let Some(pid) = launcher.exit_with {
        command.env("KTRLR_DAEMON_EXIT_WITH", pid.to_string());
    }
    // SAFETY: setsid is async-signal-safe and the closure does nothing else.
    // A new session keeps the daemon alive when the client's terminal closes.
    unsafe {
        command.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    command.spawn().map_err(|e| {
        unavailable(format!(
            "cannot start the ktrl daemon ({}): {e}",
            launcher.exe.display()
        ))
    })
}

fn open_log(paths: &Paths) -> io::Result<File> {
    fs::create_dir_all(&paths.data_home)?;
    let path = paths.log();
    let log = OpenOptions::new().create(true).append(true).open(&path)?;
    if log.metadata()?.len() > LOG_LIMIT {
        log.set_len(0)?;
    }
    Ok(log)
}

/// How often a stop wait asks the daemon that answers for its pid: each ask is a connection and a `hello`.
const PID_POLL: Duration = Duration::from_millis(100);

/// The pid of the daemon that answers now. A stopping daemon may take the
/// connection into its backlog and never read it, so the ask gets its own
/// short `patience`, not the client's minute.
fn answering_pid(paths: &Paths, patience: Duration) -> Option<u32> {
    let stream = UnixStream::connect(&paths.socket).ok()?;
    let mut conn = Client::new(stream).ok()?;
    conn.writer.set_write_timeout(Some(patience)).ok()?;
    conn.reader.get_ref().set_read_timeout(Some(patience)).ok()?;
    conn.greet("ktrl stop wait", None, None).ok()?;
    daemon_pid(&mut conn)
}

fn daemon_pid(conn: &mut Client) -> Option<u32> {
    conn.call("daemon.status", json!({})).ok()?["pid"].as_u64().and_then(|pid| u32::try_from(pid).ok())
}

/// Waits until the daemon with `pid` has stopped: nothing answers on the
/// socket and `daemon.lock` is free, so a daemon started next does not lose
/// the lock race against its predecessor. A daemon with another pid that
/// answers counts too. Something may start a new daemon as soon as the old
/// one goes, such as a hub's link that runs `ktrl daemon stdio` here
/// (t-acblgutn), and the new one serves only once it holds `daemon.lock`, so
/// the old one has let go of it. A pid is compared, not checked for life: a
/// daemon whose starter never reaps it stays a zombie after it exits.
fn wait_until_stopped(paths: &Paths, pid: Option<u32>, timeout: Duration) -> Result<(), RpcError> {
    let deadline = Instant::now() + timeout;
    let mut next_ask = Instant::now();
    loop {
        if UnixStream::connect(&paths.socket).is_err()
            && lock_is_free(&paths.run_dir.join("daemon.lock"))
        {
            return Ok(());
        }
        if let Some(pid) = pid
            && Instant::now() >= next_ask
        {
            next_ask = Instant::now() + PID_POLL;
            let answering = answering_pid(paths, PID_POLL.max(deadline.saturating_duration_since(Instant::now())).min(Duration::from_secs(1)));
            if answering.is_some_and(|other| other != pid) {
                return Ok(());
            }
        }
        if Instant::now() >= deadline {
            return Err(unavailable(format!(
                "the ktrl daemon did not stop within {}s",
                timeout.as_secs()
            )));
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

fn lock_is_free(path: &Path) -> bool {
    match OpenOptions::new().write(true).open(path) {
        Ok(file) => flock(&file, libc::LOCK_EX | libc::LOCK_NB).is_ok(),
        Err(_) => true,
    }
}

fn flock(file: &File, operation: libc::c_int) -> io::Result<()> {
    loop {
        // SAFETY: flock takes a descriptor that `file` keeps open for the call.
        if unsafe { libc::flock(file.as_raw_fd(), operation) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}
