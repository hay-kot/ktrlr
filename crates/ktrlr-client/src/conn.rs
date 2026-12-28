use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use ktrlr_proto::{ErrorKind, GENERATION, HelloParams, HelloResult, Message, Paths, RpcError, SubscribeParams, SubscribeResult, Topic, held_reply, read_line, request, slow_reply, write_line};
use serde_json::{Value, json};

use crate::sys::{self, Stream};
use crate::{Connected, Launcher, Notice, replaces};

const START_TIMEOUT: Duration = Duration::from_secs(15);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(10);
/// Long enough for any op, and four daemon heartbeats; short enough that a
/// stuck daemon fails the call or the subscription.
const READ_TIMEOUT: Duration = Duration::from_secs(60);

fn unavailable(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Unavailable, message)
}

fn io_error(e: io::Error) -> RpcError {
    unavailable(format!("daemon connection failed: {e}"))
}

pub struct Client {
    reader: BufReader<Stream>,
    writer: Stream,
    next_id: u64,
    hello: Option<HelloResult>,
    patience: Duration,
    timed_out: bool,
}

impl Client {
    fn new(stream: Stream) -> Result<Self, RpcError> {
        stream.set_read_timeout(Some(READ_TIMEOUT)).map_err(io_error)?;
        let writer = stream.try_clone().map_err(io_error)?;
        Ok(Client { reader: BufReader::new(stream), writer, next_id: 1, hello: None, patience: READ_TIMEOUT, timed_out: false })
    }

    /// How long a call waits for its answer from now on, instead of a minute.
    pub fn set_patience(&mut self, patience: Duration) -> Result<(), RpcError> {
        self.patience = patience;
        self.reader.get_ref().set_read_timeout(Some(patience)).map_err(io_error)
    }

    /// A call got no answer in time. The daemon still works on it and answers nothing else on this connection, so drop
    /// the client; sending the call again may do its work twice.
    pub fn timed_out(&self) -> bool {
        self.timed_out
    }

    fn greet(&mut self, params: HelloParams) -> Result<(), RpcError> {
        // Every connection of the app names the computer the person sits at, the pooled ones that answer asks too.
        let at_screen = params.client.as_deref().is_some_and(|client| client.starts_with(ktrlr_proto::APP_CLIENT));
        let device = params.device.clone().or_else(|| at_screen.then(ktrlr_proto::host_name));
        let params = HelloParams { generation: Some(GENERATION), device, ..params };
        let result = self.call("hello", serde_json::to_value(params).expect("hello params serialize"))?;
        self.hello = Some(serde_json::from_value(result).map_err(|e| unavailable(format!("bad hello reply: {e}")))?);
        Ok(())
    }

    /// The daemon's `hello` reply.
    pub fn hello(&self) -> &HelloResult {
        self.hello.as_ref().expect("a client is greeted before it is handed out")
    }

    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
        let id = self.next_id;
        self.next_id += 1;
        let held = held_reply(method, &params).or_else(|| slow_reply(method));
        if let Some(held) = held {
            self.reader.get_ref().set_read_timeout(Some(self.patience + held)).map_err(io_error)?;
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
            self.reader.get_ref().set_read_timeout(Some(self.patience)).map_err(io_error)?;
        }
        answer
    }

    fn read(&mut self) -> Result<Message, RpcError> {
        let mut line = Vec::new();
        let read = read_line(&mut self.reader, &mut line);
        if read.as_ref().is_err_and(|e| matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut)) {
            self.timed_out = true;
            return Err(unavailable("the daemon did not answer in time; it may still do the work".to_owned()));
        }
        if !read.map_err(io_error)? {
            return Err(unavailable("the daemon closed the connection"));
        }
        let text = std::str::from_utf8(&line).map_err(|e| unavailable(format!("daemon sent invalid UTF-8: {e}")))?;
        Message::parse(text)
    }

    /// Turns this connection into an event stream. Empty `topics` means every
    /// topic. The reply holds the snapshot and the seq that events follow.
    pub fn subscribe(mut self, topics: Vec<Topic>) -> Result<(SubscribeResult, Events), RpcError> {
        let reply = self.call("events.subscribe", serde_json::to_value(SubscribeParams { topics }).expect("subscribe params serialize"))?;
        let reply = serde_json::from_value(reply).map_err(|e| unavailable(format!("bad subscribe reply: {e}")))?;
        Ok((reply, Events { client: self }))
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
    pub fn closer(&self) -> Result<Stream, RpcError> {
        self.client.writer.try_clone().map_err(io_error)
    }
}

/// Connects to the daemon and sends `hello` as `client`. With a `launcher`
/// it starts the daemon when none answers and replaces one older than this
/// build. A newer daemon is kept: it may serve clients that need it, and it
/// speaks this build's protocol as long as `hello` accepted the generation.
pub fn connect(paths: &Paths, launcher: Option<&Launcher>, client: &str, caller: Option<String>, token: Option<String>) -> Result<(Client, Connected), RpcError> {
    connect_with(paths, launcher, HelloParams { client: Some(client.to_owned()), caller, token, ..HelloParams::default() })
}

/// Like [`connect`], with the whole `hello` to send (`generation` is always this build's).
pub fn connect_with(paths: &Paths, launcher: Option<&Launcher>, hello: HelloParams) -> Result<(Client, Connected), RpcError> {
    let (mut conn, started) = greeted(paths, launcher, hello.clone())?;
    let mut connected = Connected { version: conn.hello().version.clone(), machine_id: conn.hello().machine_id.clone(), started, replaced: None };
    if launcher.is_some() && replaces(&connected.version) {
        let old = connected.version.clone();
        let pid = daemon_pid(&mut conn);
        let _ = conn.call("daemon.stop", json!({}));
        drop(conn);
        wait_until_stopped(paths, pid, STOP_TIMEOUT)?;
        let (again, started) = greeted(paths, launcher, hello)?;
        conn = again;
        connected = Connected { version: conn.hello().version.clone(), machine_id: conn.hello().machine_id.clone(), started, replaced: Some(old) };
    }
    Ok((conn, connected))
}

/// Like [`connect`], but never starts or replaces a daemon.
pub fn connect_existing(paths: &Paths, client: &str) -> Result<Client, RpcError> {
    greeted(paths, None, HelloParams { client: Some(client.to_owned()), ..HelloParams::default() }).map(|(client, _)| client)
}

/// Connects without `hello`, starting the daemon when absent and replacing one
/// older than this build, as [`connect`] does. The remote end of a relay speaks
/// the protocol itself, so the check uses a connection of its own. A hub that
/// installed a newer ktrl on a machine reaches that build, not the daemon an
/// older ktrl left running there (t-yelit0h4). When the check cannot greet the
/// daemon (another generation), the relay still connects, so the hub's own
/// `hello` names the problem.
pub fn connect_raw(paths: &Paths, launcher: &Launcher) -> Result<Stream, RpcError> {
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

fn greeted(paths: &Paths, launcher: Option<&Launcher>, hello: HelloParams) -> Result<(Client, bool), RpcError> {
    let (stream, started) = stream_to(paths, launcher)?;
    let mut conn = Client::new(stream)?;
    conn.greet(hello)?;
    Ok((conn, started))
}

fn stream_to(paths: &Paths, launcher: Option<&Launcher>) -> Result<(Stream, bool), RpcError> {
    match Stream::connect(&paths.socket) {
        Ok(stream) => return Ok((stream, false)),
        Err(e) if sys::no_daemon_at(&e) => {}
        Err(e) => return Err(io_error(e)),
    }
    let Some(launcher) = launcher else {
        return Err(unavailable(format!("no ktrl daemon answers on {}", paths.socket.display())).hint("any ktrl op starts one"));
    };
    start_daemon(paths, launcher)
}

/// Serialises starters on `start.lock`, so clients that race spawn one
/// daemon. `true` means this call spawned it.
///
/// `start.lock` does not cover a daemon whose starter gave up (the hub kills a
/// relay that waits too long) or one that is stopping: it holds `daemon.lock`
/// with no socket yet, or no more, and the daemon this call spawns loses that
/// lock and exits. Then this call waits for that daemon's socket, and spawns
/// again if it lets go of the lock without one.
fn start_daemon(paths: &Paths, launcher: &Launcher) -> Result<(Stream, bool), RpcError> {
    sys::create_private_dir(&paths.run_dir).map_err(|e| unavailable(format!("cannot create {}: {e}", paths.run_dir.display())))?;
    let lock_path = paths.run_dir.join("start.lock");
    let lock = OpenOptions::new().create(true).truncate(false).write(true).open(&lock_path).map_err(|e| unavailable(format!("cannot open {}: {e}", lock_path.display())))?;
    lock.lock().map_err(|e| unavailable(format!("cannot lock {}: {e}", lock_path.display())))?;

    // Another starter may have finished while this one waited for the lock.
    if let Ok(stream) = Stream::connect(&paths.socket) {
        return Ok((stream, false));
    }
    let daemon_lock = paths.run_dir.join("daemon.lock");
    let mut child = Some(spawn_daemon(paths, launcher)?);
    let deadline = Instant::now() + START_TIMEOUT;
    let log_hint = format!("see {}", paths.log().display());
    loop {
        match Stream::connect(&paths.socket) {
            Ok(stream) => return Ok((stream, true)),
            Err(e) if !sys::no_daemon_at(&e) => return Err(io_error(e)),
            Err(_) => {}
        }
        match child.as_mut().map(Child::try_wait) {
            // It lost daemon.lock to another daemon. That one may have let go before this poll saw the exit, so the lock being
            // free now does not make this a failure: spawn again below.
            Some(Ok(Some(status))) if status.code() == Some(i32::from(ErrorKind::Conflict.exit_code())) => child = None,
            // A daemon that exits at once with the lock free (a bad socket path, a bad config) will never answer; report it now
            // instead of after the full timeout.
            Some(Ok(Some(status))) if !sys::lock_held(&daemon_lock) => {
                return Err(unavailable(format!("the ktrl daemon exited at start ({status})")).hint(log_hint));
            }
            Some(Ok(Some(_))) => child = None,
            None if !sys::lock_held(&daemon_lock) => child = Some(spawn_daemon(paths, launcher)?),
            _ => {}
        }
        if Instant::now() >= deadline {
            return Err(unavailable(format!("the ktrl daemon did not answer within {}s", START_TIMEOUT.as_secs())).hint(log_hint));
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

fn spawn_daemon(paths: &Paths, launcher: &Launcher) -> Result<Child, RpcError> {
    let log = open_log(paths).map_err(|e| unavailable(format!("cannot open {}: {e}", paths.log().display())))?;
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
    sys::detach(&mut command);
    spawn::spawn(&mut command).map_err(|e| unavailable(format!("cannot start the ktrl daemon ({}): {e}", launcher.exe.display())))
}

/// The data home and `daemon.log` are made private here, before the daemon opens its stores in them: the daemon's own lockdown
/// (`private_data`) runs only after that.
fn open_log(paths: &Paths) -> io::Result<File> {
    let mut dir = fs::DirBuilder::new();
    dir.recursive(true);
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        dir.mode(0o700);
        options.mode(0o600);
    }
    dir.create(&paths.data_home)?;
    let path = paths.log();
    let log = options.open(&path)?;
    if log.metadata()?.len() > ktrlr_proto::log::LIMIT {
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
    let stream = Stream::connect(&paths.socket).ok()?;
    let mut conn = Client::new(stream).ok()?;
    conn.writer.set_write_timeout(Some(patience)).ok()?;
    conn.reader.get_ref().set_read_timeout(Some(patience)).ok()?;
    conn.greet(HelloParams { client: Some("ktrl stop wait".into()), ..HelloParams::default() }).ok()?;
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
        if Stream::connect(&paths.socket).is_err() && lock_is_free(&paths.run_dir.join("daemon.lock")) {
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
            return Err(unavailable(format!("the ktrl daemon did not stop within {}s", timeout.as_secs())));
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

fn lock_is_free(path: &Path) -> bool {
    match OpenOptions::new().write(true).open(path) {
        Ok(file) => file.try_lock().is_ok(),
        Err(_) => true,
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn the_daemon_log_and_a_new_data_home_are_private_from_the_start() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let data_home = root.join("data");
        let paths = super::Paths { config_home: root.join("config"), data_home: data_home.clone(), run_dir: root.join("run"), socket: root.join("run/s.sock") };
        super::open_log(&paths).unwrap();
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&data_home), 0o700);
        assert_eq!(mode(&paths.log()), 0o600);
    }
}
