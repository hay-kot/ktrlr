//! A hub against a real machine over real ssh, through a real herdr-core: the
//! container `scripts/box up` starts (remote-machines design, "Outside CI").
//! Manual only: `mise run box-test`. Without the box every test here is ignored.
//! A box started with `scripts/box up --stable` runs the last stable release's
//! ktrl: the tests that need this build's ktrl there then skip.
//!
//! The hub runs in a scratch daemon with its own core session. Its ssh is the
//! box's wrapper (`ssh -F <box config>`): first on PATH for the daemon, and
//! `HC_SSH` for core. Both use the box's key and known_hosts and never your
//! own `~/.ssh`.

#![cfg(unix)]

mod common;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::Duration;

use common::Scratch;
use serde_json::{Value, json};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const BOX: &str = "box";

struct TheBox {
    bin: PathBuf,
    ssh: PathBuf,
    container: String,
    hc: PathBuf,
    /// `stable` when the box runs the last stable release's ktrl, `build` for this build's.
    ktrl: String,
    ktrl_version: String,
}

impl TheBox {
    fn from_env() -> TheBox {
        let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} is not set: run `scripts/box up`, then `mise run box-test`"));
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let hc = std::env::var_os("KTRLR_TEST_HC").map_or_else(|| core_client::pin::pinned_dir(&home).join("hc"), PathBuf::from);
        TheBox {
            bin: var("KTRLR_BOX_BIN").into(),
            ssh: var("KTRLR_BOX_SSH").into(),
            container: var("KTRLR_BOX_CONTAINER"),
            hc,
            ktrl: var("KTRLR_BOX_KTRL"),
            ktrl_version: var("KTRLR_BOX_KTRL_VERSION"),
        }
    }

    fn known_hosts(&self) -> PathBuf {
        self.ssh.join("known_hosts")
    }

    /// Runs `args` on the box as the login user.
    fn exec(&self, args: &[&str]) -> Output {
        spawn::output(Command::new("docker").args(["exec", "-u", "can", "-e", "HOME=/home/can", &self.container]).args(args).stdin(Stdio::null())).unwrap()
    }

    fn remote_ktrl(&self) -> String {
        format!("/home/can/.local/share/ktrlr/bin/ktrl-{}", self.ktrl_version)
    }

    /// The box's sshd host key, as `ssh-keyscan` reads it through the wrapper's port. An sshd that starts again closes connections for a moment.
    fn trust_host_key(&self) {
        let config = std::fs::read_to_string(self.ssh.join("config")).unwrap();
        let port = config.lines().find_map(|l| l.trim().strip_prefix("Port ")).unwrap().trim().to_owned();
        let key = test_support::wait_for_some("sshd to give its host key", || {
            let scan = spawn::output(Command::new("ssh-keyscan").args(["-p", &port, "-t", "ed25519", "127.0.0.1"]).stdin(Stdio::null())).unwrap();
            Some(scan.stdout).filter(|key| !key.is_empty())
        });
        std::fs::write(self.known_hosts(), key).unwrap();
    }
}

/// The hub: a scratch daemon on a core session of its own, with the box's `ssh` first on PATH.
struct Hub<'a> {
    the_box: &'a TheBox,
    scratch: Scratch,
    session: String,
    env: Vec<(String, String)>,
}

impl Hub<'_> {
    fn new(the_box: &TheBox) -> Hub<'_> {
        let path = format!("{}:{}", the_box.bin.display(), std::env::var("PATH").unwrap_or_default());
        // The daemon finds `ssh` on PATH; core takes its ssh program from HC_SSH.
        let env = vec![("PATH".into(), path), ("HC_SSH".into(), the_box.bin.join("ssh").display().to_string())];
        Hub { the_box, scratch: Scratch::new(), session: format!("kbox{}", std::process::id()), env }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = self.scratch.command(args);
        command.env("KTRLR_HC", &self.the_box.hc).env("KTRLR_HC_SESSION", &self.session);
        for (k, v) in &self.env {
            command.env(k, v);
        }
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        common::run_with_deadline(self.command(args))
    }

    fn json(&self, args: &[&str]) -> Value {
        let output = self.run(args);
        assert_eq!(output.status.code(), Some(0), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
        common::parse_line(&output.stdout)
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.scratch.path("data/daemon.log")).unwrap_or_default()
    }

    fn hc(&self, args: &[&str]) -> Output {
        let mut command = Command::new(&self.the_box.hc);
        command.args(args).env("HC_SESSION", &self.session);
        for (k, v) in &self.env {
            command.env(k, v);
        }
        spawn::output(command.stdin(Stdio::null())).unwrap()
    }

    /// What a person runs when `machine.add` says hc is missing (the machine-add mod shows it): core installs its own hc there.
    /// Then `machine.update` installs ktrl and links, as Retry does.
    fn install_hc_then_update(&self) -> Value {
        let added = self.hc(&["machine", "add", BOX, "--install", "--json"]);
        assert!(added.status.success(), "hc machine add --install: {} {}", String::from_utf8_lossy(&added.stdout), String::from_utf8_lossy(&added.stderr));
        self.json(&["machine", "update", BOX, "--wait"])
    }

    /// Core's own row for the box.
    fn core_row(&self) -> Value {
        let out = self.hc(&["machine", "ls", "--json"]);
        let listed: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("hc machine ls: {}", String::from_utf8_lossy(&out.stderr)));
        listed["machines"].as_array().unwrap().iter().find(|m| m["name"] == BOX).cloned().unwrap_or(Value::Null)
    }

    fn machine(&self) -> Value {
        self.json(&["machine", "list"])["machines"].as_array().unwrap().iter().find(|m| m["name"] == BOX).cloned().unwrap_or(Value::Null)
    }

    /// Calls any op with any input through `ktrl mcp`, which hands both to the daemon unchecked, as an older client
    /// would. The error is `<kind>: <message>`. `--tools all`: the default list leaves most ops out.
    fn call(&self, op: &str, input: Value) -> Result<Value, String> {
        use std::io::Write;
        let mut command = self.command(&["mcp", "--tools", "all"]);
        let mut child = spawn::spawn(command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())).unwrap();
        let initialize = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "box", "version": "1"}}});
        let call = json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": op.replace('.', "_"), "arguments": input}});
        writeln!(child.stdin.take().unwrap(), "{initialize}\n{call}").unwrap();
        let output = child.wait_with_output().unwrap();
        let replies = String::from_utf8_lossy(&output.stdout).into_owned();
        let reply: Value = replies
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find(|r| r["id"] == 2)
            .unwrap_or_else(|| panic!("ktrl mcp gave no reply to {op}: {replies} {}", String::from_utf8_lossy(&output.stderr)));
        let text = reply["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{reply}")).to_owned();
        if reply["result"]["isError"] == true { Err(text) } else { Ok(serde_json::from_str(&text).unwrap_or(Value::String(text))) }
    }
}

impl Drop for Hub<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let log = self.log();
            let tail: Vec<&str> = log.lines().rev().take(40).collect();
            eprintln!("hub daemon.log, last lines:\n{}", tail.into_iter().rev().collect::<Vec<_>>().join("\n"));
        }
        let _ = self.hc(&["machine", "rm", BOX, "--json"]);
        let _ = common::run_with_deadline(self.command(&["daemon", "stop"]));
        test_support::end_core_session(&self.the_box.hc, &self.session);
    }
}

/// The box as a machine nobody has added yet: no host key here, no herdr-core there, its ktrl daemon stopped.
/// None, with a note, when the box runs another ktrl than `ktrl` (`build` or `stable`).
fn the_box_running(ktrl: &str) -> Option<TheBox> {
    let the_box = TheBox::from_env();
    if the_box.ktrl != ktrl {
        eprintln!("skipped: the box runs the {} ktrl and this test needs the {ktrl} one (scripts/box up{})", the_box.ktrl, if ktrl == "stable" { " --stable" } else { "" });
        return None;
    }
    std::fs::write(the_box.known_hosts(), "").unwrap();
    let ktrl = the_box.remote_ktrl();
    let reset = the_box.exec(&["sh", "-c", &format!("\"{ktrl}\" daemon stop >/dev/null 2>&1; pkill -u can herdr-core; rm -rf ~/.local/bin/hc ~/.local/bin/herdr-core ~/.local/share/ktrlr/bin/hc ~/.local/share/ktrlr/bin/herdr-core ~/.local/state/herdr-core ~/.local/share/herdr-core; exit 0")]);
    assert!(reset.status.success(), "resetting the box: {}", String::from_utf8_lossy(&reset.stderr));
    Some(the_box)
}

fn error_of(output: &Output) -> Value {
    let text = String::from_utf8_lossy(&output.stderr);
    serde_json::from_str(text.trim().lines().last().unwrap_or("")).unwrap_or_else(|_| panic!("stderr is not an error: {text}"))
}

/// Every probe is a command over real ssh: poll at a quarter second, not test_support's 50 ms.
fn wait_for(what: &str, mut probe: impl FnMut() -> bool) {
    test_support::poll(what, Duration::from_millis(250), || probe().then_some(()));
}

#[test]
#[ignore = "needs scripts/box up; run with mise run box-test"]
fn machine_add_over_real_ssh_refuses_an_unknown_host_key_then_links_once_it_is_known() {
    let Some(the_box) = the_box_running("build") else { return };
    let hub = Hub::new(&the_box);

    let refused = hub.run(&["machine", "add", BOX, "--wait"]);
    assert_ne!(refused.status.code(), Some(0), "an unknown host key must not link");
    let error = error_of(&refused);
    assert_eq!(error["detail"]["reason"], "host_key", "core names the host key problem: {error}");
    assert_eq!(hub.machine(), Value::Null, "a failed add leaves no machine behind");

    the_box.trust_host_key();
    let missing = hub.run(&["machine", "add", BOX, "--wait"]);
    assert_eq!(error_of(&missing)["detail"]["reason"], "hc_missing", "core asks a person before it installs hc");
    hub.install_hc_then_update();
    let linked = hub.machine();
    assert_eq!(linked["link"], "connected", "{linked}");
    assert_eq!(linked["version"], VERSION);
    // A person's `hc machine add --install` used the box's default core session; update moved it to ktrl's (hc-llh8imex).
    assert_eq!(hub.core_row()["session"], "ktrlr", "{}", hub.core_row());
    assert!(linked["warning"].is_null(), "{linked}");

    // hc-2ya1sqfz: the box's daemon takes its core from the folder ktrl is in.
    let links = the_box.exec(&["sh", "-c", "cd ~/.local/share/ktrlr/bin && test -x hc && test -x herdr-core && readlink hc herdr-core"]);
    let shown = String::from_utf8_lossy(&links.stdout).into_owned();
    assert!(links.status.success() && shown.lines().count() == 2 && shown.lines().all(|l| l.ends_with("/herdr-core")), "{shown}");

    // hc-llh8imex: a session's terminals on the box are in the core session the hub reaches.
    // Its own name: the box's daemon keeps its sessions from run to run.
    let name = format!("boxed-{}", std::process::id());
    let created = hub.json(&["session", "create", &name, "--machine", BOX, "--path", "/home/can", "--agent", "sh", "--wait"]);
    let terminal = created["terminals"].as_array().and_then(|t| t.first()).and_then(|t| t["address"].as_str()).unwrap_or_else(|| panic!("{created}")).to_owned();
    assert!(terminal.starts_with("box/"), "{created}");
    let got = hub.hc(&["get", &terminal, "--json"]);
    assert!(got.status.success(), "hc get {terminal} from the hub: {}", String::from_utf8_lossy(&got.stderr));

    // hc-0te4v8bk slice 2: terminal and session ops reach the box's core through the hub.
    let id = created["id"].as_str().unwrap().to_owned();
    let listed = hub.json(&["terminal", "list", "--all"]);
    assert!(listed.to_string().contains(&format!("\"{terminal}\"")), "terminal.list shows {terminal}: {listed}");
    let screen = |hub: &Hub, args: &[&str]| hub.json(args).to_string();
    hub.json(&["terminal", "send", &terminal, "echo terminal-$((40+2))", "--force"]);
    wait_for("terminal.send to show on the box", || screen(&hub, &["terminal", "read", &terminal]).contains("terminal-42"));
    // Without the interrupt the shell stays in sleep past wait_for's minute.
    hub.json(&["terminal", "send", &terminal, "sleep 300", "--force"]);
    std::thread::sleep(Duration::from_millis(500));
    hub.json(&["terminal", "keys", &terminal, "ctrl+c"]);
    hub.json(&["terminal", "send", &terminal, "echo keys-$((60+3))", "--force"]);
    wait_for("terminal.keys to interrupt on the box", || screen(&hub, &["terminal", "read", &terminal]).contains("keys-63"));
    hub.json(&["session", "send", &id, "echo session-$((50+1))", "--force"]);
    wait_for("session.send to show in session.read", || screen(&hub, &["session", "read", &id]).contains("session-51"));
    let opened = hub.json(&["session", "open", &id, "shell"]);
    let extra = opened["terminal"].as_str().unwrap_or_else(|| panic!("{opened}"));
    assert!(extra.starts_with("box/"), "session.open starts the terminal on the box: {opened}");
    assert!(hub.hc(&["get", extra, "--json"]).status.success(), "{extra} is in the box's core");
    hub.json(&["session", "delete", &id, "--force"]);

    // hc-cye1162f: a launcher looks for its program on the box, in the login shell there.
    let top = hub.json(&["machine", "which", "top", "--machine", BOX]);
    assert_eq!((top["machine"].as_str(), top["found"].as_str()), (Some(BOX), Some("/usr/bin/top")), "{top}");
    let lazygit = hub.json(&["machine", "which", "lazygit", "--machine", BOX]);
    assert!(lazygit["found"].is_null(), "the box has no lazygit: {lazygit}");

    let status = the_box.exec(&[&the_box.remote_ktrl(), "daemon", "status"]);
    let remote: Value = serde_json::from_slice(&status.stdout).unwrap_or_else(|_| panic!("ktrl on the box: {}", String::from_utf8_lossy(&status.stderr)));
    assert_eq!(hub.machine()["machine_id"], remote["machine_id"], "the hub links to the box's own daemon");
}

/// A release server on this machine, laid out like GitHub Releases, that lists the box's Linux ktrl.
struct Releases {
    child: Child,
    url: String,
    _dir: tempfile::TempDir,
}

impl Releases {
    fn serving(ktrl: &Path, platform: &str) -> Releases {
        use sha2::Digest;
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path().join(format!("download/v{VERSION}"));
        std::fs::create_dir_all(&at).unwrap();
        let bytes = std::fs::read(ktrl).unwrap();
        std::fs::write(at.join(format!("ktrl-{platform}")), &bytes).unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let url = format!("http://127.0.0.1:{port}");
        let sha: String = sha2::Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        let manifest = json!({"version": VERSION, "targets": {}, "ktrl": {platform: {"url": format!("{url}/download/v{VERSION}/ktrl-{platform}"), "sha256": sha}}});
        std::fs::write(at.join("latest.json"), manifest.to_string()).unwrap();
        let child =
            spawn::spawn(Command::new("python3").args(["-m", "http.server", &port.to_string(), "--bind", "127.0.0.1"]).current_dir(dir.path()).stdout(Stdio::null()).stderr(Stdio::null())).unwrap();
        wait_for("the release server", || std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());
        Releases { child, url, _dir: dir }
    }
}

impl Drop for Releases {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
#[ignore = "needs scripts/box up; run with mise run box-test"]
fn machine_update_installs_the_release_ktrl_for_the_boxs_platform_through_core() {
    let Some(the_box) = the_box_running("build") else { return };
    the_box.trust_host_key();
    let uname = String::from_utf8(the_box.exec(&["uname", "-m"]).stdout).unwrap();
    let platform = format!("linux-{}", if uname.trim() == "x86_64" { "x86_64" } else { "aarch64" });
    let releases = Releases::serving(&the_box.ssh.parent().unwrap().join("ktrl-linux"), &platform);
    let kept = format!("{}.kept", the_box.remote_ktrl());
    assert!(the_box.exec(&["mv", &the_box.remote_ktrl(), &kept]).status.success());
    struct PutBack<'a>(&'a TheBox, String);
    impl Drop for PutBack<'_> {
        fn drop(&mut self) {
            let _ = self.0.exec(&["sh", "-c", &format!("rm -f {0}.part-*; mv -f {1} {0}", self.0.remote_ktrl(), self.1)]);
        }
    }
    let _put_back = PutBack(&the_box, kept);
    // What an earlier update left: an idle older ktrl, and an older one a process still runs.
    let bin = "/home/can/.local/share/ktrlr/bin";
    let (idle, running) = (format!("{bin}/ktrl-0.0.1"), format!("{bin}/ktrl-0.0.2"));
    let script = format!("printf '#!/bin/sh\\nsleep \"$1\"\\n' > {running} && chmod 755 {running} && : > {idle} && ({running} 120 >/dev/null 2>&1 &)");
    assert!(the_box.exec(&["sh", "-c", &script]).status.success());
    struct StopOld<'a>(&'a TheBox, String, String);
    impl Drop for StopOld<'_> {
        fn drop(&mut self) {
            let _ = self.0.exec(&["sh", "-c", &format!("pkill -f '{1} ' ; rm -f {0} {1}", self.1, self.2)]);
        }
    }
    let _stop_old = StopOld(&the_box, idle.clone(), running.clone());

    let mut hub = Hub::new(&the_box);
    hub.env.push(("KTRLR_RELEASES_URL".into(), releases.url.clone()));
    let updated = hub.install_hc_then_update();
    assert_eq!(hub.machine()["link"], "connected", "{}", hub.machine());

    let logs = hub.json(&["run", "logs", updated["run_id"].as_str().unwrap()]);
    let log = serde_json::to_string(&logs).unwrap();
    assert!(log.contains(&format!("fetching ktrl {VERSION} for {platform}")) && log.contains(&format!("installed ktrl {VERSION}")), "{logs}");
    let version = the_box.exec(&[&the_box.remote_ktrl(), "--version"]);
    assert!(String::from_utf8_lossy(&version.stdout).contains(VERSION));
    let leftovers = the_box.exec(&["sh", "-c", &format!("ls {}.part-* 2>/dev/null | wc -l", the_box.remote_ktrl())]);
    assert_eq!(String::from_utf8_lossy(&leftovers.stdout).trim(), "0", "no part file stays");

    assert!(log.contains(&format!("removed {idle}")) && log.contains(&format!("kept {running}: a process runs it")), "{logs}");
    let exists = |path: &str| the_box.exec(&["test", "-e", path]).status.success();
    assert!(!exists(&idle) && exists(&running) && exists(&the_box.remote_ktrl()));
}

/// hc-r17pphiz, as on lab-agent-01: core already knows the box (an `hc machine
/// add` from a terminal, in the box's default session) and ktrl is not there
/// yet. Core keeps one entry per machine and session, so the add in session
/// ktrlr makes `box-2`; it takes the name `box` over from the old entry. The link starts as soon as
/// the daemon reads core's list and fails with ktrl missing. machine.add still
/// installs ktrl, and its link step waits for an attempt after the install.
#[test]
#[ignore = "needs scripts/box up; run with mise run box-test"]
fn machine_add_installs_and_links_a_machine_core_already_knows() {
    let Some(the_box) = the_box_running("build") else { return };
    the_box.trust_host_key();
    let uname = String::from_utf8(the_box.exec(&["uname", "-m"]).stdout).unwrap();
    let platform = format!("linux-{}", if uname.trim() == "x86_64" { "x86_64" } else { "aarch64" });
    let releases = Releases::serving(&the_box.ssh.parent().unwrap().join("ktrl-linux"), &platform);
    let kept = format!("{}.kept", the_box.remote_ktrl());
    assert!(the_box.exec(&["mv", &the_box.remote_ktrl(), &kept]).status.success());
    struct PutBack<'a>(&'a TheBox, String);
    impl Drop for PutBack<'_> {
        fn drop(&mut self) {
            let _ = self.0.exec(&["sh", "-c", &format!("rm -f {0}.part-*; mv -f {1} {0}", self.0.remote_ktrl(), self.1)]);
        }
    }
    let _put_back = PutBack(&the_box, kept);

    let mut hub = Hub::new(&the_box);
    hub.env.push(("KTRLR_RELEASES_URL".into(), releases.url.clone()));
    let known = hub.hc(&["machine", "add", BOX, "--install", "--json"]);
    assert!(known.status.success(), "hc machine add --install: {}", String::from_utf8_lossy(&known.stderr));
    let tried = hub.run(&["machine", "add", BOX, "--wait"]);
    if !tried.status.success() {
        let runs = hub.json(&["run", "list"]);
        let id = runs["runs"][0]["id"].as_str().unwrap_or_default().to_owned();
        panic!("{}\n{}", String::from_utf8_lossy(&tried.stderr), hub.json(&["run", "logs", &id]));
    }
    let added = common::parse_line(&tried.stdout);
    assert_eq!(added["machine"]["link"], "connected", "{added}");
    let logs = serde_json::to_string(&hub.json(&["run", "logs", added["run_id"].as_str().unwrap()])).unwrap();
    assert!(logs.contains("core reached box in session default: box-2 replaces it") && logs.contains(&format!("installed ktrl {VERSION}")), "{logs}");
    assert_eq!(hub.core_row()["session"], "ktrlr", "{}", hub.core_row());
}

/// The op catalog of this build: each op's input schema gives the hub an input it accepts and routes to the box.
const CATALOG: &str = include_str!("../../../api/ktrl-ops.json");

/// Gap ops the refusal check leaves out, and why: the hub answers each one itself before it routes, so no input makes it reach
/// the box's surface check.
const LEFT_OUT: &[(&str, &str)] = &[
    ("session.revive", "it acts on the calling session, and the test's ktrl mcp runs in no session"),
    (
        "input.active",
        "the hub answers it itself and passes the report on to each linked machine in the background, where it skips or falls back by that machine's surface: the caller never gets a refusal",
    ),
    ("drive.send_comments", "the hub runs it and reads the document's draft first: with no draft comments on the box it stops there"),
    ("notification.raise", "the hub keeps the notifications of every machine's targets itself: it never sends one to the box"),
    ("notification.read", "the hub keeps the notifications of every machine's targets itself: it never sends one to the box"),
];

/// The hub says an agent's name as `terminal` to a machine whose op predates `agent` (`machines/older_agents.rs`), or leaves it
/// out where the op takes the session's files. Such a call is not refused: it reaches the box.
fn said_in_older_words(op: &str, field: Option<&str>, theirs: &Value) -> bool {
    let by_terminal = (op.starts_with("conversation.") && op != "conversation.adopt") || ["session.read", "session.send", "review.send", "terminal.hc"].contains(&op);
    let takes_terminal = theirs["ops"][op].as_array().is_some_and(|fields| fields.contains(&json!("terminal")));
    field == Some("agent") && ((by_terminal && takes_terminal) || ["conversation.attach", "conversation.files"].contains(&op))
}

/// Fields beyond the required ones that an op's own input check wants before the hub routes the call.
const EXTRA_INPUT: &[(&str, &str)] = &[
    ("conversation.model", r#"{"model": "from-the-hub"}"#),
    ("conversation.send", r#"{"text": "from the hub"}"#),
    ("session.send", r#"{"text": "from the hub"}"#),
    ("terminal.hc", r#"{"args": ["list"]}"#),
];

/// A value of `schema`'s type for field `name`. A string is an id on the box in the shape the hub checks, so an op that
/// routes by a session, task, run, share, project or workspace sends the call there. `session` is a real session on the box:
/// the hub looks a session up before it routes.
fn placeholder(schema: &Value, defs: &Value, name: &str, session: &str) -> Value {
    if let Some(reference) = schema["$ref"].as_str() {
        return placeholder(&defs[reference.trim_start_matches("#/$defs/")], defs, name, session);
    }
    if !schema["const"].is_null() {
        return schema["const"].clone();
    }
    if let Some(value) = schema["enum"].as_array().and_then(|values| values.iter().find(|v| !v.is_null())) {
        return value.clone();
    }
    for key in ["anyOf", "oneOf", "allOf"] {
        if let Some(branch) = schema[key].as_array().and_then(|branches| branches.iter().find(|b| b["type"] != "null")) {
            return placeholder(branch, defs, name, session);
        }
    }
    let kind = match &schema["type"] {
        Value::Array(kinds) => kinds.iter().filter_map(Value::as_str).find(|k| *k != "null").unwrap_or("null"),
        kind => kind.as_str().unwrap_or("object"),
    };
    match kind {
        "string" => match name {
            "machine" => json!(BOX),
            "session" => json!(session),
            "project" => json!(format!("{BOX}/drive/from-the-hub")),
            "workspace" => json!(format!("{BOX}/workspace/from-the-hub")),
            "agent" => json!("claude"),
            "app" => json!("from-the-hub"),
            _ => json!(format!("{BOX}/from-the-hub")),
        },
        "integer" | "number" => json!(1),
        "boolean" => json!(false),
        "array" => {
            let wanted = schema["minItems"].as_u64().unwrap_or(0);
            Value::Array((0..wanted).map(|_| placeholder(&schema["items"], defs, name, session)).collect())
        }
        "object" => {
            let mut object = serde_json::Map::new();
            for field in schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                object.insert(field.to_owned(), placeholder(&schema["properties"][field], defs, field, session));
            }
            Value::Object(object)
        }
        _ => Value::Null,
    }
}

/// The schema of `path` (`a.b`) inside an op's input schema.
fn field_schema<'a>(mut schema: &'a Value, defs: &'a Value, path: &str) -> &'a Value {
    for part in path.split('.') {
        while let Some(reference) = schema["$ref"].as_str() {
            schema = &defs[reference.trim_start_matches("#/$defs/")];
        }
        schema = &schema["properties"][part];
    }
    schema
}

/// The input of a call to `op` that the hub routes to the box: every required field, `machine` when the op takes one, the
/// op's `EXTRA_INPUT`, and `field` (a gap of the box's surface) when given.
fn input_for(op: &Value, field: Option<&str>, session: &str) -> Value {
    let schema = &op["input_schema"];
    let defs = &schema["$defs"];
    let mut input = placeholder(schema, defs, "", session);
    if schema["properties"].get("machine").is_some() {
        input["machine"] = json!(BOX);
    }
    // An agent belongs to a session: an op that takes an agent checks for one before it routes.
    if schema["properties"].get("session").is_some() {
        input["session"] = json!(session);
    }
    if let Some((_, extra)) = EXTRA_INPUT.iter().find(|(name, _)| *name == op["name"]) {
        let extra: Value = serde_json::from_str(extra).unwrap();
        input.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    }
    if let Some(path) = field {
        let value = placeholder(field_schema(schema, defs, path), defs, path.rsplit('.').next().unwrap(), session);
        let mut at = &mut input;
        for part in path.split('.') {
            at = at.as_object_mut().unwrap().entry(part).or_insert_with(|| json!({}));
        }
        *at = value;
    }
    input
}

/// t-lxpvrwhp, the last row of the daemon-compatibility design's test matrix: a hub of this build links the last
/// stable release's ktrl over real ssh, as it finds it on the machine. The hub lists that ktrl's version and how it
/// compares, refuses each op and input field the stable surface lacks before it sends anything, and still runs the
/// calls both surfaces have. While the two surfaces match, the refusals have no case to check.
#[test]
#[ignore = "needs scripts/box up --stable; run with mise run box-test"]
fn a_hub_links_the_last_stable_ktrl_and_refuses_only_what_its_surface_lacks() {
    let Some(the_box) = the_box_running("stable") else { return };
    the_box.trust_host_key();
    let hub = Hub::new(&the_box);
    let added = hub.hc(&["machine", "add", BOX, "--install", "--json"]);
    assert!(added.status.success(), "hc machine add --install: {} {}", String::from_utf8_lossy(&added.stdout), String::from_utf8_lossy(&added.stderr));
    wait_for("the hub to link the box's stable ktrl", || hub.machine()["link"] == "connected");

    let linked = hub.machine();
    let stable = the_box.ktrl_version.as_str();
    let skew = match ktrlr_proto::version::order(stable, VERSION) {
        Some(std::cmp::Ordering::Less) => "older",
        Some(std::cmp::Ordering::Greater) => "newer",
        _ => "same",
    };
    assert_eq!((linked["version"].as_str(), linked["skew"].as_str(), &linked["outdated"]), (Some(stable), Some(skew), &json!(skew == "older")), "{linked}");

    let ours = hub.json(&["machine", "surface", "local"]);
    let theirs = hub.json(&["machine", "surface", BOX]);
    assert_eq!(linked["surface"], theirs["hash"], "{linked}");
    let catalog: Value = serde_json::from_str(CATALOG).unwrap();
    let catalog: std::collections::HashMap<&str, &Value> = catalog["ops"].as_array().unwrap().iter().map(|op| (op["name"].as_str().unwrap(), op)).collect();
    let mut gaps = Vec::new();
    for (op, fields) in ours["ops"].as_object().unwrap() {
        let have = theirs["ops"].get(op).and_then(Value::as_array);
        let missing: Vec<Option<String>> = match have {
            None => vec![None],
            Some(have) => fields.as_array().unwrap().iter().filter(|f| !have.contains(f)).map(|f| Some(f.as_str().unwrap().to_owned())).collect(),
        };
        for field in missing {
            gaps.push((op.clone(), field));
        }
    }
    eprintln!("ktrl {stable} lacks {} ops and fields of this build ({VERSION}), surfaces {} and {}", gaps.len(), theirs["hash"], ours["hash"]);
    assert_eq!(gaps.is_empty(), theirs["hash"] == ours["hash"], "the hash differs exactly when the surfaces do");
    // The box's daemon keeps its sessions from run to run, so the name is new each time.
    let named = format!("gaps-{}", std::process::id());
    let created = hub.json(&["session", "create", &named, "--machine", BOX, "--path", "/tmp", "--agent", "sh"]);
    let session = created["id"].as_str().filter(|id| id.starts_with("box/")).unwrap_or_else(|| panic!("a session on the box: {created}")).to_owned();
    let mut not_refused = Vec::new();
    for (op, field) in &gaps {
        if let Some((_, why)) = LEFT_OUT.iter().find(|(name, _)| name == op) {
            eprintln!("left out: {op}: {why}");
            continue;
        }
        let entry = catalog.get(op.as_str()).unwrap_or_else(|| panic!("{op} is in this build's surface but not in api/ktrl-ops.json"));
        let input = input_for(entry, field.as_deref(), &session);
        let refused = hub.call(op, input.clone());
        // Only a list that merges every machine answers: it says in the box's row that it sent the box nothing.
        let merges = op.ends_with(".list");
        let in_its_row = refused.as_ref().ok().filter(|_| merges).and_then(|v| v["machines"].as_array()).and_then(|rows| rows.iter().find(|m| m["name"] == BOX)).and_then(|m| m["error"].as_str());
        // A field the box lacks altogether is named whole: a gap in `agent.extras` is refused as `agent`.
        let names_the_gap = |e: &str| {
            e.contains(op.as_str())
                && e.contains(stable)
                && field.as_deref().is_none_or(|f| f.match_indices('.').map(|(at, _)| &f[..at]).chain([f]).any(|named| e.contains(&format!("has no {named};"))))
        };
        let ok = match (&refused, in_its_row) {
            _ if said_in_older_words(op, field.as_deref(), &theirs) => !refused.as_ref().is_err_and(|e| e.starts_with("unsupported: ")),
            (Err(e), _) => e.starts_with("unsupported: ") && names_the_gap(e),
            (Ok(_), Some(e)) => names_the_gap(e) && e.ends_with("nothing was sent"),
            _ => false,
        };
        if !ok {
            not_refused.push(format!("{op} {input}: {refused:?}"));
        }
    }
    assert!(not_refused.is_empty(), "{} gap calls were not refused for the gap:\n{}", not_refused.len(), not_refused.join("\n"));

    let title = format!("From the hub {}", std::process::id());
    let created = hub.json(&["task", "create", &title, "--type", "epic", "--machine", BOX]);
    assert_eq!(created["machine"], BOX, "{created}");
    let listed = the_box.exec(&[&the_box.remote_ktrl(), "task", "list"]);
    assert!(String::from_utf8_lossy(&listed.stdout).contains(&title), "the stable ktrl stored the hub's task: {}", String::from_utf8_lossy(&listed.stderr));
}

/// Links the box and waits until its daemon answers. That daemon finds its core beside its ktrl, where `machine.update` puts it: here the
/// test does, since an update would also replace a stable ktrl.
fn link(hub: &Hub) {
    hub.the_box.trust_host_key();
    let added = hub.hc(&["machine", "add", BOX, "--install", "--json"]);
    assert!(added.status.success(), "hc machine add --install: {} {}", String::from_utf8_lossy(&added.stdout), String::from_utf8_lossy(&added.stderr));
    let linked = hub.the_box.exec(&["sh", "-c", "core=$(readlink -f ~/.local/bin/herdr-core) && ln -sf \"$core\" ~/.local/share/ktrlr/bin/hc && ln -sf \"$core\" ~/.local/share/ktrlr/bin/herdr-core"]);
    assert!(linked.status.success(), "{}", String::from_utf8_lossy(&linked.stderr));
    wait_for("the hub to link the box", || hub.machine()["link"] == "connected");
}

/// A session on the box with a plain shell in it. The box's daemon keeps its sessions from run to run, so each has a new name.
fn shell_on_the_box(hub: &Hub, name: &str) -> String {
    let name = format!("{name}-{}", std::process::id());
    let created = hub.json(&["session", "create", &name, "--machine", BOX, "--path", "/tmp", "--agent", "sh", "--wait"]);
    created["id"].as_str().filter(|id| id.starts_with("box/")).unwrap_or_else(|| panic!("a session on the box: {created}")).to_owned()
}

/// The connection for ends over real ssh, also to a ktrl from before it existed: the box needs nothing new for it.
#[test]
#[ignore = "needs scripts/box up; run with mise run box-test"]
fn a_stop_on_the_box_does_not_wait_for_another_call_there() {
    let the_box = TheBox::from_env();
    let the_box = the_box_running(&the_box.ktrl).unwrap();
    let hub = Hub::new(&the_box);
    link(&hub);
    let (held, stopped) = (shell_on_the_box(&hub, "held"), shell_on_the_box(&hub, "stopped"));
    wait_for("the connection for ends", || hub.log().contains("the connection for ends is open"));

    const NEVER_PRINTED: &str = "no-program-prints-this";
    std::thread::scope(|scope| {
        let wait = scope.spawn(|| hub.run(&["terminal", "hc", "--session", &held, "--timeout", "40", "--", "wait", "--output", NEVER_PRINTED, "--timeout", "40"]));
        wait_for("hc wait on the box", || the_box.exec(&["pgrep", "-f", NEVER_PRINTED]).status.success());
        let state = hub.json(&["session", "stop", &stopped])["state"].clone();
        let held_on = !wait.is_finished() && the_box.exec(&["pgrep", "-f", NEVER_PRINTED]).status.success();
        the_box.exec(&["pkill", "-f", NEVER_PRINTED]);
        assert_eq!(state, "stopped");
        assert!(held_on, "the stop waited for the other call");
        wait.join().unwrap();
    });
    hub.json(&["session", "delete", &held, "--force"]);
    hub.json(&["session", "delete", &stopped, "--force"]);
}

/// An sshd that lets the hub's first two connections run their command and does `third` with any other.
struct LoginLimit<'a>(&'a TheBox);

impl LoginLimit<'_> {
    fn on<'a>(the_box: &'a TheBox, third: &str) -> LoginLimit<'a> {
        // The daemon that a connection starts must not keep the connection's place.
        let command = format!(
            r#"#!/bin/sh
case "$SSH_ORIGINAL_COMMAND" in *"daemon stdio"*) ;; *) exec sh -c "$SSH_ORIGINAL_COMMAND" ;; esac
for place in 1 2; do
  exec 9> "/tmp/login-$place"
  if flock -n 9; then sh -c "$SSH_ORIGINAL_COMMAND" 9>&-; exit; fi
done
echo asked >> /tmp/third-logins
{third}
"#
        );
        let limit = LoginLimit(the_box);
        limit.as_root(&format!("rm -f /tmp/login-* /tmp/third-logins; cat > /usr/local/bin/login-limit <<'EOF'\n{command}EOF\nchmod 755 /usr/local/bin/login-limit; echo 'ForceCommand /usr/local/bin/login-limit' > /etc/ssh/sshd_config.d/limit.conf; kill -HUP 1"));
        limit
    }

    fn as_root(&self, script: &str) {
        let out = spawn::output(Command::new("docker").args(["exec", "-u", "root", &self.0.container, "sh", "-c", script]).stdin(Stdio::null())).unwrap();
        assert!(out.status.success(), "{script}: {}", String::from_utf8_lossy(&out.stderr));
    }
}

impl Drop for LoginLimit<'_> {
    fn drop(&mut self) {
        let _ = spawn::output(
            Command::new("docker")
                .args(["exec", "-u", "root", &self.0.container, "sh", "-c", "rm -f /etc/ssh/sshd_config.d/limit.conf /tmp/login-* /tmp/third-logins; kill -HUP 1"])
                .stdin(Stdio::null()),
        );
    }
}

/// An ssh server can limit the logins of a user, and a login can wait for a person who is not there.
#[test]
#[ignore = "needs scripts/box up; run with mise run box-test"]
fn a_box_that_does_not_let_a_third_connection_in_stays_online_and_a_stop_reaches_it() {
    for third in ["echo 'too many logins' >&2; exit 254", "exec sleep 600"] {
        let the_box = TheBox::from_env();
        let the_box = the_box_running(&the_box.ktrl).unwrap();
        let _limit = LoginLimit::on(&the_box, third);
        let hub = Hub::new(&the_box);
        link(&hub);
        wait_for("the hub to give the third connection up", || hub.log().contains("cannot open a connection for ends"));
        let session = shell_on_the_box(&hub, "limited");
        assert_eq!(hub.json(&["session", "stop", &session])["state"], "stopped", "{third}");
        hub.json(&["session", "delete", &session, "--force"]);
        assert_eq!(hub.machine()["link"], "connected", "{third}");
        assert!(!hub.log().contains("machine link lost"), "{third}: {}", hub.log());
        let asked = the_box.exec(&["cat", "/tmp/third-logins"]);
        assert_eq!(String::from_utf8_lossy(&asked.stdout).lines().count(), 1, "{third}: it is tried once");
    }
}
