//! What every daemon test binary shares: a socket-safe temp folder, a serving thread and a JSON-RPC connection.

// Each `tests/*.rs` file is its own binary and uses a different part of this module.
#![allow(dead_code)]

#[cfg(unix)]
pub mod processes;

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ktrlr_daemon::{Daemon, Listener, Stream};
use ktrlr_proto::{GENERATION, Paths};
use serde_json::{Value, json};

/// Generous on purpose: tests run while other sessions build, and on macOS a daemon waits seconds for its FSEvents streams.
pub const TIMEOUT: Duration = Duration::from_secs(30);

/// A test daemon's home folder. When it drops, also in a panic, the processes started for it end first and then the folder goes: a
/// process that still writes there can put a file back, and an agent's host polls for as long as its folder stays. On Windows only the
/// folder goes. A daemon's threads can write after that, and `test_support::scratch` removes what they put back.
pub struct Home(tempfile::TempDir);

impl Home {
    pub fn path(&self) -> &Path {
        self.0.path()
    }

    #[cfg(unix)]
    pub fn name(&self) -> String {
        self.path().file_name().unwrap().to_string_lossy().into_owned()
    }
}

#[cfg(unix)]
impl Drop for Home {
    fn drop(&mut self) {
        processes::end(&self.name());
    }
}

/// A home whose socket path stays under `sun_path`'s limit: macOS' own temp folder is too long for it, Windows' is short enough.
pub fn socket_tempdir(prefix: &str) -> Home {
    let home = Home(tempfile::Builder::new().prefix(prefix).tempdir_in(test_support::scratch::root()).unwrap());
    #[cfg(unix)]
    processes::watch(&home.name());
    home
}

/// Runs a script the test just wrote, before a step with a time limit does. macOS scans each new executable on its first run, one at a
/// time for the whole Mac, so under load that run alone can outlast the step's limit, and the step runs again late or never.
pub fn first_run(script: &mut std::process::Command) {
    assert!(spawn::output(script.stdin(std::process::Stdio::null())).unwrap().status.success(), "{script:?}");
}

/// Binds the daemon's socket and serves it on a thread of its own.
pub fn serve(daemon: &Daemon, paths: &Paths) -> JoinHandle<anyhow::Result<()>> {
    let listener = Listener::bind(&paths.socket).unwrap();
    let serving = daemon.clone();
    std::thread::spawn(move || serving.serve(listener))
}

pub struct Conn {
    pub stream: Stream,
    pub reader: BufReader<Stream>,
    pub next_id: u64,
}

impl Conn {
    /// A connection that has not said hello yet.
    pub fn connect(socket: &Path) -> Conn {
        let stream = Stream::connect(socket).unwrap();
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        stream.set_write_timeout(Some(TIMEOUT)).unwrap();
        Conn { reader: BufReader::new(stream.try_clone().unwrap()), stream, next_id: 0 }
    }

    /// A connection that has said hello with the current generation.
    pub fn greeted(socket: &Path) -> Conn {
        let mut conn = Conn::connect(socket);
        conn.call("hello", json!({"generation": GENERATION})).unwrap();
        conn
    }

    pub fn send(&mut self, value: &Value) {
        writeln!(self.stream, "{value}").unwrap();
    }

    #[track_caller]
    pub fn read(&mut self) -> Value {
        match self.try_read() {
            Ok(line) => line,
            Err(error) => panic!("no line to read (the read timeout is {TIMEOUT:?}): {error}"),
        }
    }

    /// The next line, or why none came: past the read timeout, macOS and Linux say WouldBlock and Windows TimedOut.
    /// The read already waited the whole timeout, so a caller fails on the error rather than reading again.
    fn try_read(&mut self) -> std::io::Result<Value> {
        let mut line = String::new();
        if self.reader.read_line(&mut line)? == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        Ok(serde_json::from_str(&line).unwrap())
    }

    pub fn at_eof(&mut self) -> bool {
        let mut line = String::new();
        matches!(self.reader.read_line(&mut line), Ok(0))
    }

    /// The `result`, or the `error` object as `Err`. Events that arrive before the reply are dropped.
    #[track_caller]
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let asked = Instant::now();
        loop {
            let mut reply = match self.try_read() {
                Ok(reply) => reply,
                Err(error) => panic!("no reply to {method} after {:?}: {error}", asked.elapsed()),
            };
            if reply["id"] != json!(id) {
                continue;
            }
            return match reply.get_mut("error") {
                Some(error) => Err(error.take()),
                None => Ok(reply["result"].take()),
            };
        }
    }

    /// The data of the next event that `pick` accepts, skipping the others.
    #[track_caller]
    pub fn event_matching(&mut self, mut pick: impl FnMut(&str, &Value) -> bool) -> Value {
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            let line = self.read();
            if line["method"] == "event" && pick(line["params"]["type"].as_str().unwrap(), &line["params"]["data"]) {
                return line["params"]["data"].clone();
            }
        }
        panic!("no matching event");
    }
}
