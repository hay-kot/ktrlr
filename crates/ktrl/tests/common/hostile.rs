//! The hostile-machine harness (remote-machines design, test plan). A relay that
//! sits between the hub and a remote daemon's `Scratch::stdio_argv()` and
//! misbehaves on command. It runs as the machine's argv override, so the hub
//! meets it the way it meets a bad ssh session.
//!
//! The relay reads a control file at every line, so a test changes its
//! behavior while the link is up. Keys of the control file:
//!
//! - `exit`: exit at once, before any line (unreachable).
//! - `banner`: text printed before the first relayed line (noisy login shell).
//! - `delay_ms`: wait this long before each line sent to the hub (slow).
//! - `freeze_on`: a method name. From the first request with that method, this relay forwards nothing in either direction (frozen).
//! - `drop_reply_to`: a method name. The first reply to a request with that method is not forwarded, once per relay process.
//! - `close_on`: a method name. The reply to a request with that method is cut in half and the relay exits (closed mid-reply).
//! - `generation`: replaces the protocol generation in the reply to `hello`.

use std::path::PathBuf;

use super::Scratch;

const RELAY: &str = r#"import json, os, subprocess, sys, threading, time

control, argv = sys.argv[1], sys.argv[2:]

def mode():
    try:
        with open(control) as f:
            return json.load(f)
    except Exception:
        return {}

m = mode()
if m.get("exit"):
    sys.exit(1)
out = sys.stdout.buffer
if m.get("banner"):
    out.write(m["banner"].encode())
    out.flush()

child = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
frozen = threading.Event()
methods = {}
once = set()

def up():
    for line in sys.stdin.buffer:
        if frozen.is_set():
            continue
        try:
            request = json.loads(line)
        except Exception:
            request = {}
        method = request.get("method")
        if method and method == mode().get("freeze_on"):
            frozen.set()
            open(control + ".frozen", "w").close()
            continue
        if "id" in request:
            methods[request["id"]] = method
        try:
            child.stdin.write(line)
            child.stdin.flush()
        except Exception:
            break
    try:
        child.stdin.close()
    except Exception:
        pass

threading.Thread(target=up, daemon=True).start()

def down():
    for line in child.stdout:
        if frozen.is_set():
            continue
        m = mode()
        if m.get("delay_ms"):
            # A test that calls behave() mid-delay must not wait out the whole sleep.
            end = time.time() + m["delay_ms"] / 1000
            while time.time() < end and mode().get("delay_ms"):
                time.sleep(0.02)
        try:
            reply = json.loads(line)
        except Exception:
            reply = {}
        method = methods.pop(reply["id"], None) if "id" in reply and "method" not in reply else None
        if method == "hello" and m.get("generation") is not None and "result" in reply:
            reply["result"]["generation"] = m["generation"]
            line = (json.dumps(reply) + "\n").encode()
        if method and method == m.get("drop_reply_to") and "drop" not in once:
            once.add("drop")
            continue
        if method and method == m.get("close_on"):
            out.write(line[: len(line) // 2])
            out.flush()
            os._exit(0)
        out.write(line)
        out.flush()

# Interpreter shutdown, after a normal end or an exception such as a broken
# pipe, runs while up() is still blocked reading stdin, and Python aborts there
# (macOS shows "Python quit unexpectedly"). Every way out skips it.
try:
    down()
finally:
    try:
        out.flush()
    except Exception:
        pass
    os._exit(0)
"#;

/// A relay in front of one remote daemon, steered by its control file.
pub struct Hostile {
    control: PathBuf,
    pub argv: Vec<String>,
}

impl Hostile {
    /// Writes the relay into `home` and wraps `remote_argv`. The relay starts as a plain relay.
    pub fn new(home: &Scratch, remote_argv: &[String]) -> Hostile {
        home.write_file("hostile-relay.py", RELAY);
        let control = home.path("hostile-control.json");
        std::fs::write(&control, "{}").unwrap();
        let mut argv = vec!["python3".to_owned(), home.path("hostile-relay.py").display().to_string(), control.display().to_string()];
        argv.extend(remote_argv.iter().cloned());
        Hostile { control, argv }
    }

    /// Replaces the control file. A relay that is already running reads it at its next line.
    pub fn set(&self, control: serde_json::Value) {
        let part = self.control.with_extension("part");
        std::fs::write(&part, control.to_string()).unwrap();
        std::fs::rename(&part, &self.control).unwrap();
    }

    /// Waits until a relay has frozen on `freeze_on`, so a call is in flight and unanswered.
    pub fn wait_frozen(&self) {
        let marker = PathBuf::from(format!("{}.frozen", self.control.display()));
        super::wait_for("the relay to freeze", || marker.exists());
    }

    pub fn behave(&self) {
        self.set(serde_json::json!({}));
    }
}
