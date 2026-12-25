//! A hub against a real machine over real ssh, through a real herdr-core: the
//! container `scripts/box up` starts (remote-machines design, "Outside CI").
//! Manual only: `mise run box-test`. Without the box every test here is ignored.
//! A box started with `scripts/box up --stable` runs the last stable release's
//! ktrl: then only the compatibility test runs, and the others skip.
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

    /// The box's sshd host key, as `ssh-keyscan` reads it through the wrapper's port.
    fn trust_host_key(&self) {
        let config = std::fs::read_to_string(self.ssh.join("config")).unwrap();
        let port = config.lines().find_map(|l| l.trim().strip_prefix("Port ")).unwrap().trim().to_owned();
        let scan = spawn::output(Command::new("ssh-keyscan").args(["-p", &port, "-t", "ed25519", "127.0.0.1"]).stdin(Stdio::null())).unwrap();
        assert!(!scan.stdout.is_empty(), "ssh-keyscan read no key: {}", String::from_utf8_lossy(&scan.stderr));
        std::fs::write(self.known_hosts(), scan.stdout).unwrap();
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
            let log = std::fs::read_to_string(self.scratch.path("data/daemon.log")).unwrap_or_default();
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
    let mut gaps = Vec::new();
    for (op, fields) in ours["ops"].as_object().unwrap() {
        let Some(have) = theirs["ops"].get(op).and_then(Value::as_array) else {
            gaps.push((op.clone(), json!({ "machine": BOX })));
            continue;
        };
        for field in fields.as_array().unwrap().iter().filter(|f| !have.contains(f)) {
            let mut input = json!({ "machine": BOX });
            let mut at = &mut input;
            for part in field.as_str().unwrap().split('.') {
                at = at.as_object_mut().unwrap().entry(part).or_insert_with(|| json!({}));
            }
            *at = json!("from the hub");
            gaps.push((op.clone(), input));
        }
    }
    eprintln!("ktrl {stable} lacks {} ops and fields of this build ({VERSION}), surfaces {} and {}", gaps.len(), theirs["hash"], ours["hash"]);
    assert_eq!(gaps.is_empty(), theirs["hash"] == ours["hash"], "the hash differs exactly when the surfaces do");
    // A list that merges every machine answers, and says in the box's row that it sent the box nothing.
    for (op, input) in gaps {
        let refused = hub.call(&op, input.clone());
        let in_its_row = refused.as_ref().ok().and_then(|v| v["machines"].as_array()).and_then(|rows| rows.iter().find(|m| m["name"] == BOX)).and_then(|m| m["error"].as_str());
        let ok = match (&refused, in_its_row) {
            (Err(e), _) => e.starts_with("unsupported: ") && e.contains(&op) && e.contains(stable),
            (Ok(_), Some(e)) => e.contains(&op) && e.contains(stable) && e.ends_with("nothing was sent"),
            _ => false,
        };
        assert!(ok, "{op} {input}: {refused:?}");
    }

    let title = format!("From the hub {}", std::process::id());
    let created = hub.json(&["task", "create", &title, "--type", "epic", "--machine", BOX]);
    assert_eq!(created["machine"], BOX, "{created}");
    let listed = the_box.exec(&[&the_box.remote_ktrl(), "task", "list"]);
    assert!(String::from_utf8_lossy(&listed.stdout).contains(&title), "the stable ktrl stored the hub's task: {}", String::from_utf8_lossy(&listed.stderr));
}
