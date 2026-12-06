#![allow(dead_code)]

use std::io::Read;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use tempfile::TempDir;

mod hostile;
pub use hostile::Hostile;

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
/// A terminal command (`read`, `send`, ...) prints `hc-stdout.txt` and `hc-stderr.txt` when they exist and exits with the number in `hc-code.txt` (0 without it).
/// `hc connect` runs `fake-core.py`, a core with the terminals of `terminals.json`, none without it.
const FAKE_HC: &str = r#"#!/bin/sh
d=$(dirname "$0")
if [ "$1" = connect ]; then exec python3 "$d/fake-core.py"; fi
echo "$*" >> "$d/hc-calls.log"
case "$1 $2" in
  "machine ls") cat "$d/machines.json" ;;
  "machine add"|"machine rm"|"machine update"|"machine rename")
    if [ -f "$d/fail-$2.json" ]; then cat "$d/fail-$2.json" >&2; exit 1; fi
    if [ -f "$d/after-$2.json" ]; then cp "$d/after-$2.json" "$d/machines.json"; fi
    echo '{}' ;;
  "read "*|"send "*|"keys "*|"get "*|"wait "*|"interrupt "*|"kill "*|"rm "*|"label "*|"keep "*|"put "*)
    if [ -f "$d/hc-stdout.txt" ]; then cat "$d/hc-stdout.txt"; fi
    if [ -f "$d/hc-stderr.txt" ]; then cat "$d/hc-stderr.txt" >&2; fi
    if [ -f "$d/hc-code.txt" ]; then exit "$(cat "$d/hc-code.txt")"; fi ;;
  *) echo "fake hc: $*" >&2; exit 2 ;;
esac
"#;

/// A herdr-core that holds no terminals unless the scratch folder has `terminals.json` (a list of terminals, which `terminal.list` answers
/// narrowed by the `labels` it is given): it answers hello, then `terminal.list` with the list and every other call with an error.
/// A session op that has to end or look for terminals then works without a core, and one that starts a terminal fails,
/// unless the scratch folder holds a file named `allow-run`: then `terminal.run` answers the address t1, starts nothing,
/// and appends its params as one JSON line to `runs.log`.
const FAKE_CORE: &str = r#"import json, os, struct, sys
here = os.path.dirname(os.path.abspath(__file__))
marker = os.path.join(here, "allow-run")
out, src = sys.stdout.buffer, sys.stdin.buffer
src.readline()
out.write(b'{"jsonrpc":"2.0","id":0,"result":{"version":"fake"}}\n')
out.flush()
while True:
    header = src.read(9)
    if len(header) < 9:
        break
    channel, kind, size = struct.unpack("<IBI", header[:4] + header[4:5] + header[5:9])
    payload = src.read(size)
    if channel != 0 or kind != 0:
        continue
    request = json.loads(payload)
    if request.get("method") == "terminal.list":
        held = []
        if os.path.exists(os.path.join(here, "terminals.json")):
            with open(os.path.join(here, "terminals.json")) as listed:
                held = json.load(listed)
        wanted = (request.get("params") or {}).get("labels") or {}
        held = [t for t in held if all(t.get("labels", {}).get(k) == v for k, v in wanted.items())]
        reply = {"jsonrpc": "2.0", "id": request["id"], "result": {"terminals": held}}
    elif request.get("method") == "terminal.run" and os.path.exists(marker):
        with open(os.path.join(here, "runs.log"), "a") as log:
            log.write(json.dumps(request.get("params")) + "\n")
        reply = {"jsonrpc": "2.0", "id": request["id"], "result": {"address": "t1"}}
    else:
        reply = {"jsonrpc": "2.0", "id": request["id"], "error": {"code": -32000, "message": "the fake core holds no terminals"}}
    body = json.dumps(reply).encode()
    out.write(struct.pack("<IBI", 0, 0, len(body)) + body)
    out.flush()
"#;

/// A stand-in for `ssh` in `port.forward`: it records its arguments in `ssh-calls.log` and its pid in `ssh-pids.log`, then
/// listens where `-L 127.0.0.1:<local>:localhost:<port>` says and relays each connection to
/// 127.0.0.1:<port> here, which plays the machine's localhost. A host with `refuse` in its name
/// fails as ssh does on a refused login.
const FAKE_SSH: &str = r#"#!/usr/bin/env python3
import os, socket, sys, threading
here = os.path.dirname(os.path.abspath(__file__))
with open(os.path.join(here, "ssh-calls.log"), "a") as log:
    log.write(" ".join(sys.argv[1:]) + "\n")
with open(os.path.join(here, "ssh-pids.log"), "a") as log:
    log.write(str(os.getpid()) + "\n")
if "refuse" in sys.argv[-1]:
    sys.stderr.write(sys.argv[-1] + ": Permission denied (publickey).\n")
    sys.exit(255)
spec = sys.argv[sys.argv.index("-L") + 1]
_, local, _, port = spec.split(":")
server = socket.socket()
server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
server.bind(("127.0.0.1", int(local)))
server.listen(16)
def pipe(a, b):
    try:
        while True:
            data = a.recv(65536)
            if not data:
                break
            b.sendall(data)
    except OSError:
        pass
    finally:
        for s in (a, b):
            try: s.shutdown(socket.SHUT_RDWR)
            except OSError: pass
def relay(client):
    try:
        upstream = socket.create_connection(("127.0.0.1", int(port)))
    except OSError:
        client.close()
        return
    threading.Thread(target=pipe, args=(client, upstream), daemon=True).start()
    pipe(upstream, client)
while True:
    client, _ = server.accept()
    threading.Thread(target=relay, args=(client,), daemon=True).start()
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
        scratch.write_executable("ssh", FAKE_SSH);
        scratch.write_file("fake-core.py", FAKE_CORE);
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

    /// `PATH` with this scratch home's `bin` folder first, where `install_gh` puts a `gh` the daemon finds instead of the real one.
    fn path_with_bin(&self) -> std::ffi::OsString {
        let mut paths = vec![self.path("bin")];
        paths.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
        std::env::join_paths(paths).unwrap()
    }

    /// A `gh` that logs each call's arguments to `bin/gh-args.log` and prints `answer`, so a daemon of this home polls no real GitHub.
    /// `set_gh_answer` changes what it prints.
    pub fn install_gh(&self, answer: &str) {
        std::fs::create_dir_all(self.path("bin")).unwrap();
        self.write_executable("bin/gh", "#!/bin/sh\nd=$(dirname \"$0\")\necho \"$*\" >> \"$d/gh-args.log\"\ncase \"$*\" in *issueOrPullRequest*) if [ -f \"$d/gh-lookup.json\" ]; then cat \"$d/gh-lookup.json\"; else echo '{\"data\":{}}'; fi; exit 0;; esac\ncat \"$d/gh-answer.json\"\n");
        self.set_gh_answer(answer);
    }

    /// What the stub `gh` prints for the lookup of the state of items the search no longer returns.
    pub fn set_gh_lookup(&self, answer: &str) {
        self.write_file("bin/gh-lookup.json", answer);
    }

    pub fn set_gh_answer(&self, answer: &str) {
        self.write_file("bin/gh-answer.json", answer);
    }

    /// How many times the daemon of this home ran `gh`.
    pub fn gh_calls(&self) -> usize {
        std::fs::read_to_string(self.path("bin/gh-args.log")).map_or(0, |log| log.matches("api -i graphql").count())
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
            .env("KTRLR_SSH", root.join("ssh"))
            .env("PATH", self.path_with_bin())
            .env("KTRLR_HC_SESSION", "ktrl-test")
            // The daemon marks a claude chat's folder trusted in Claude Code's config; keep that off the real ~/.claude.json.
            .env("CLAUDE_CONFIG_DIR", root.join("claude"))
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
            var("CLAUDE_CONFIG_DIR", &root.join("claude")),
            "KTRLR_HC_SESSION=ktrl-test".into(),
            format!("PATH={}", self.path_with_bin().to_string_lossy()),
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

impl Scratch {
    /// Writes a session record before this daemon starts, as an earlier daemon would have left it.
    /// Its launch starts no terminals, so start, stop and recycle need no core.
    pub fn seed_session(&self, id: &str, name: &str, path: &str, state: sessions::State) {
        self.seed_session_of(id, name, path, "", state);
    }

    /// Like `seed_session`, for a session cloned from `remote`, so it has a repo.
    pub fn seed_session_of(&self, id: &str, name: &str, path: &str, remote: &str, state: sessions::State) {
        std::fs::create_dir_all(self.path("data")).unwrap();
        let mut store = sessions::SessionStore::open(&self.path("data/sessions.db")).unwrap();
        let mut session = sessions::new_session(id.into(), name.into(), path.into(), remote.into(), false, Default::default(), sessions::Timestamp::now());
        session.state = state;
        session.launch = sessions::Launch { agent: None, terminals: Vec::new(), commands: Default::default() };
        store.save(&session).unwrap();
    }

    /// Writes an epic `t-epic0001` and a task `t-same0001` under it before this daemon starts, so two machines hold the same ids.
    /// The task has `status`, and `title` names both.
    pub fn seed_tasks(&self, title: &str, status: ktrlr_tasks::Status) {
        use ktrlr_tasks::{ItemType, ItemUpdate, NewItem};
        std::fs::create_dir_all(self.path("data")).unwrap();
        let mut ids = vec!["t-same0001".to_owned(), "t-epic0001".to_owned()];
        let mut store = ktrlr_tasks::TaskStore::open(&self.path("data/ktrlr.db")).unwrap().with_ids(move |_| ids.pop().expect("a seeded id"));
        let item = |kind, title: &str, parent_id: Option<String>| NewItem { kind, title: title.to_owned(), desc: String::new(), parent_id, repo: String::new(), tags: Vec::new(), session_id: String::new(), props: Default::default() };
        store.create(item(ItemType::Epic, &format!("{title} epic"), None)).unwrap();
        store.create(item(ItemType::Task, title, Some("t-epic0001".to_owned()))).unwrap();
        store.update("t-same0001", ItemUpdate { status: Some(status), ..ItemUpdate::default() }).unwrap();
    }

    /// A finished `command` run of this daemon with one step and one log line, written before the daemon starts.
    pub fn seed_run(&self, id: &str, title: &str, cwd: &str, status: runs::Status, at: i64) {
        std::fs::create_dir_all(self.path("data")).unwrap();
        let mut store = runs::RunStore::open(&self.path("data/runs.db")).unwrap();
        let now = runs::Timestamp(at);
        let run = runs::Run { id: id.into(), machine: "local".into(), kind: "command".into(), title: title.into(), status, links: runs::Links::default(), error: None, created_at: now, started_at: Some(now), ended_at: Some(now) };
        store.insert_run(&run).unwrap();
        let step = runs::Step { run_id: id.into(), idx: 0, title: title.into(), command: Some(vec!["echo".into(), title.into()]), cwd: Some(cwd.into()), env: Default::default(), status: runs::StepStatus::Succeeded, exit_code: Some(0), started_at: Some(now), ended_at: Some(now) };
        store.save_step(&step).unwrap();
        store.append_lines(id, &[runs::NewLine { step: 0, stream: runs::Stream::Stdout, text: format!("line of {}", self.path("data").display()), at: now }]).unwrap();
    }

    /// Lists `name` in the fake core's machine list.
    pub fn list_machine_in_core(&self, name: &str) {
        let machine = serde_json::json!({"name": name, "target": format!("{name}.example"), "host": format!("{name}.example"), "state": "connected", "version": "0.1.23"});
        self.write_file("machines.json", &serde_json::json!({"machines": [machine]}).to_string());
    }

    /// Makes this daemon reach machine `name` through `argv`. `link` holds `link` settings of daemon.json.
    pub fn link_to(&self, name: &str, argv: &[String], link: serde_json::Value) {
        self.list_machine_in_core(name);
        self.write_daemon_json(&serde_json::json!({"machines": {name: {"argv": argv}}, "link": link}));
    }

    /// The link state of machine `name` in `machine list`.
    pub fn link_state(&self, name: &str) -> String {
        let listed = self.json(&["machine", "list"]);
        listed["machines"].as_array().unwrap().iter().find(|m| m["name"] == name).and_then(|m| m["link"].as_str()).unwrap_or("").to_owned()
    }

    pub fn wait_for_link(&self, name: &str, state: &str) {
        wait_for(&format!("{name} to be {state}"), || self.link_state(name) == state);
    }
}

pub fn wait_for(what: &str, mut probe: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !probe() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

impl Machines {
    /// Links the local daemon to the remote as machine [`REMOTE`] and waits until it is connected.
    ///
    /// A list waits `list_ms` for a live machine before it answers from the cache as stale.
    /// The production 3 s is too short for a debug remote on a loaded machine, and these
    /// tests check what a list merges, not how fast: they wait up to 15 s unless `link`
    /// sets its own deadline. An offline machine still answers at once.
    pub fn link(&self, mut link: serde_json::Value) {
        if link.get("list_ms").is_none() {
            link["list_ms"] = serde_json::json!(15_000);
        }
        self.local.link_to(REMOTE, &self.remote.stdio_argv(), link);
        self.local.wait_for_link(REMOTE, "connected");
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
