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

/// A stand-in for `hc` that answers only `hc machine ...`, from files in the scratch folder:
/// `machines.json` is what `machine ls` prints, `after-<verb>.json` replaces it once that verb has run,
/// `fail-<verb>.json` is printed on stderr with exit 1 instead, and `hc-calls.log` records every call.
/// Without it a test daemon would read the real core's machines and link to them.
const FAKE_HC: &str = r#"#!/bin/sh
d=$(dirname "$0")
echo "$*" >> "$d/hc-calls.log"
case "$1 $2" in
  "machine ls") cat "$d/machines.json" ;;
  "machine add"|"machine rm"|"machine update"|"machine rename")
    if [ -f "$d/fail-$2.json" ]; then cat "$d/fail-$2.json" >&2; exit 1; fi
    if [ -f "$d/after-$2.json" ]; then cp "$d/after-$2.json" "$d/machines.json"; fi
    echo '{}' ;;
  *) echo "fake hc: $*" >&2; exit 2 ;;
esac
"#;

impl Scratch {
    pub fn new() -> Self {
        let scratch = Scratch {
            dir: tempfile::Builder::new()
                .prefix("ktrl-")
                .tempdir_in("/tmp")
                .unwrap(),
        };
        scratch.write_executable("hc", FAKE_HC);
        scratch.write_file("machines.json", r#"{"machines":[]}"#);
        scratch
    }

    pub fn path(&self, name: &str) -> std::path::PathBuf {
        self.dir.path().join(name)
    }

    pub fn write_file(&self, name: &str, text: &str) {
        std::fs::write(self.path(name), text).unwrap();
    }

    pub fn write_executable(&self, name: &str, text: &str) {
        use std::os::unix::fs::PermissionsExt;
        self.write_file(name, text);
        std::fs::set_permissions(self.path(name), std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Replaces this daemon's `daemon.json`. A running daemon applies it live.
    pub fn write_daemon_json(&self, json: &serde_json::Value) {
        std::fs::create_dir_all(self.path("config")).unwrap();
        self.write_file("config/daemon.json", &json.to_string());
    }

    pub fn hc_calls(&self) -> String {
        std::fs::read_to_string(self.path("hc-calls.log")).unwrap_or_default()
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let root: &Path = self.dir.path();
        let mut command = Command::new(KTRL);
        command
            .args(args)
            .env("KTRLR_DATA_HOME", root.join("data"))
            .env("KTRLR_APP_HOME", root.join("config"))
            .env("KTRLR_SOCKET", root.join("s.sock"))
            .env("KTRLR_HC", root.join("hc"))
            .env("KTRLR_HC_SESSION", "ktrl-test")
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
            var("KTRLR_HC", &root.join("hc")),
            "KTRLR_HC_SESSION=ktrl-test".into(),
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
