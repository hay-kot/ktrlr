#![allow(dead_code)]

use std::io::Read;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use tempfile::TempDir;

pub const KTRL: &str = env!("CARGO_BIN_EXE_ktrl");

/// A scratch home with its own daemon. Dropping it stops that daemon, also
/// when the test panics.
pub struct Scratch {
    // Short and under /tmp: the socket path must fit sun_path.
    pub dir: TempDir,
}

impl Scratch {
    pub fn new() -> Self {
        Scratch {
            dir: tempfile::Builder::new()
                .prefix("ktrl-")
                .tempdir_in("/tmp")
                .unwrap(),
        }
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let root: &Path = self.dir.path();
        let mut command = Command::new(KTRL);
        command
            .args(args)
            .env("KTRLR_DATA_HOME", root.join("data"))
            .env("KTRLR_APP_HOME", root.join("config"))
            .env("KTRLR_SOCKET", root.join("s.sock"))
            // A test run that is killed skips Drop; the daemon then stops on its own.
            .env("KTRLR_DAEMON_EXIT_WITH", std::process::id().to_string())
            .env_remove("XDG_RUNTIME_DIR")
            .env_remove("KTRLR_SESSION");
        command
    }

    pub fn run(&self, args: &[&str]) -> Output {
        run_with_deadline(self.command(args))
    }

    pub fn run_as(&self, session: &str, args: &[&str]) -> Output {
        let mut command = self.command(args);
        command.env("KTRLR_SESSION", session);
        run_with_deadline(command)
    }

    /// Runs `args`, expects exit 0 and parses the one JSON line on stdout.
    pub fn json(&self, args: &[&str]) -> serde_json::Value {
        let output = self.run(args);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        parse_line(&output.stdout)
    }
}

impl Scratch {
    /// The argv that reaches this daemon's protocol on stdin and stdout, the
    /// same relay a remote machine runs as `ssh <host> ktrl daemon stdio`. A
    /// test hands it to the local daemon as a machine's transport, so a second
    /// machine needs no ssh: `env` keeps it free of a shell.
    pub fn stdio_argv(&self) -> Vec<String> {
        let root: &Path = self.dir.path();
        let var = |key: &str, value: &Path| format!("{key}={}", value.display());
        vec![
            "env".into(),
            "-u".into(),
            "XDG_RUNTIME_DIR".into(),
            "-u".into(),
            "KTRLR_SESSION".into(),
            var("KTRLR_DATA_HOME", &root.join("data")),
            var("KTRLR_APP_HOME", &root.join("config")),
            var("KTRLR_SOCKET", &root.join("s.sock")),
            format!("KTRLR_DAEMON_EXIT_WITH={}", std::process::id()),
            KTRL.into(),
            "daemon".into(),
            "stdio".into(),
        ]
    }
}

/// Two machines for multi-machine tests: `local`, the daemon the client talks
/// to, and `remote` (machine name [`REMOTE`]), a second daemon with its own
/// home, reached through [`Scratch::stdio_argv`]. Each has its own data, so
/// the same names, titles and paths can exist on both, which is the case
/// that catches a lookup on one machine and a read on the other.
pub struct Machines {
    pub local: Scratch,
    pub remote: Scratch,
}

pub const REMOTE: &str = "box";

impl Machines {
    pub fn new() -> Self {
        Machines { local: Scratch::new(), remote: Scratch::new() }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = run_with_deadline(self.command(&["daemon", "stop"]));
    }
}

pub fn parse_line(bytes: &[u8]) -> serde_json::Value {
    let text = String::from_utf8_lossy(bytes);
    assert_eq!(
        text.trim_end().lines().count(),
        1,
        "expected one line, got {text:?}"
    );
    serde_json::from_str(text.trim()).unwrap()
}

/// Runs the command to the end, or kills it after 60 s.
pub fn run_with_deadline(mut command: Command) -> Output {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Drain both pipes on threads so a full pipe cannot stall the child.
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let out = std::thread::spawn(move || read_all(&mut stdout));
    let err = std::thread::spawn(move || read_all(&mut stderr));
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("command timed out: {command:?}");
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    Output {
        status,
        stdout: out.join().unwrap(),
        stderr: err.join().unwrap(),
    }
}

fn read_all(r: &mut impl Read) -> Vec<u8> {
    let mut buf = Vec::new();
    let _ = r.read_to_end(&mut buf);
    buf
}
