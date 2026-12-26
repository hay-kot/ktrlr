#![allow(dead_code)]

use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use tempfile::TempDir;

mod hostile;
#[allow(unused_imports)]
pub use hostile::Hostile;

pub const KTRL: &str = env!("CARGO_BIN_EXE_ktrl");

/// A scratch home with its own daemon. Dropping it stops that daemon, also
/// when the test panics.
pub struct Scratch {
    pub dir: TempDir,
}

/// The fakes are one binary (`testing/fake.rs`) that `install_tool` copies into the scratch folder under the name of the program it stands in for.
///
/// `hc` answers only `hc machine ...`, from files in the scratch folder:
/// `machines.json` is what `machine ls` prints, `after-<verb>.json` replaces it once that verb has run,
/// `fail-<verb>.json` is printed on stderr with exit 1 instead, and `hc-calls.log` records every call.
/// Without it a test daemon would read the real core's machines and link to them.
/// A terminal command (`read`, `send`, ...) prints `hc-stdout.txt` and `hc-stderr.txt` when they exist and exits with the number in `hc-code.txt` (0 without it). It does not end while `hc-holds` exists.
/// `hc connect` is a herdr-core with the terminals of `terminals.json` (none without it): it answers hello, then `terminal.list`
/// with the list narrowed by the `labels` it is given, and every other call with an error.
/// A session op that has to end or look for terminals then works without a core, and one that starts a terminal fails,
/// unless the scratch folder holds a file named `allow-run`: then `terminal.run` answers the address t1, starts nothing,
/// and appends its params as one JSON line to `runs.log`. While a file `run-holds` exists the answer waits for its end, and the
/// terminal is `t-late`, which is in `terminals.json` from then until `terminal.kill` ends it and writes `kills.log`.
///
/// `ssh` serves `port.forward`: it records its arguments in `ssh-calls.log` and its pid in `ssh-pids.log`, then
/// listens where `-L 127.0.0.1:<local>:localhost:<port>` says and relays each connection to
/// 127.0.0.1:<port> here, which plays the machine's localhost. A host with `refuse` in its name
/// fails as ssh does on a refused login.
///
/// `gh` (in `bin/`, see `install_gh`) logs its arguments to `gh-args.log` beside it, prints an empty answer for an `issueOrPullRequest` lookup
/// and `gh-answer.json` for everything else.
///
/// `run-env` is `env`: `-u NAME` and `KEY=VAL` arguments, then the program to replace itself with. `hostile-relay` is described in `hostile.rs`.
const FAKE: &str = env!("CARGO_BIN_EXE_ktrl-test-fake");

impl Scratch {
    pub fn new() -> Self {
        let scratch = Scratch { dir: tempfile::Builder::new().prefix("ktrl-").tempdir_in(scratch_base()).unwrap() };
        scratch.install_tool("hc");
        scratch.install_tool("ssh");
        scratch.install_tool("run-env");
        scratch.write_file("machines.json", r#"{"machines":[]}"#);
        scratch
    }

    /// Puts the fake binary at `relative` under the scratch folder, with the platform's executable suffix, and returns where it is.
    /// Never a copy where it can be helped: macOS scans each new executable file at its first start, which costs 0.2 s to
    /// 0.4 s per copy and made the suite three times slower.
    pub fn install_tool(&self, relative: &str) -> std::path::PathBuf {
        let target = self.path(&format!("{relative}{}", std::env::consts::EXE_SUFFIX));
        // A second install must not copy over the first: that would copy a hard-linked FAKE onto itself and empty it.
        if target.exists() {
            return target;
        }
        // macOS SIGKILLs a hard-linked fake now and then under load, with no log line or crash report: 7 of 40 loaded
        // `ktrl --test machines` runs lost one, and 0 of 16 with symlinks (t-lh52ejin). A symlink still names the fake by
        // its own path there, as `current_exe` reports the path it ran from. Linux resolves `current_exe` through the
        // link, so it keeps the hard link.
        #[cfg(target_os = "macos")]
        std::os::unix::fs::symlink(FAKE, &target).unwrap();
        #[cfg(not(target_os = "macos"))]
        if std::fs::hard_link(FAKE, &target).is_err() {
            std::fs::copy(FAKE, &target).unwrap();
        }
        target
    }

    /// `name` under the scratch folder; its `/` parts join with the OS separator, as the daemon writes its paths.
    pub fn path(&self, name: &str) -> std::path::PathBuf {
        name.split('/').fold(self.dir.path().to_path_buf(), |path, part| path.join(part))
    }

    pub fn write_file(&self, name: &str, text: &str) {
        std::fs::write(self.path(name), text).unwrap();
    }

    #[cfg(unix)]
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

    /// The `gh` fake in `bin`, printing `answer`, so a daemon of this home polls no real GitHub.
    /// `set_gh_answer` changes what it prints.
    pub fn install_gh(&self, answer: &str) {
        std::fs::create_dir_all(self.path("bin")).unwrap();
        self.install_tool("bin/gh");
        self.set_gh_answer(answer);
    }

    /// What the stub `gh` prints for the request of one pull request's reviewers and checks.
    pub fn set_gh_detail(&self, answer: &str) {
        self.write_file("bin/gh-detail.json", answer);
    }

    /// How many times the daemon of this home asked GitHub for a pull request's reviewers and checks.
    pub fn gh_detail_calls(&self) -> usize {
        std::fs::read_to_string(self.path("bin/gh-args.log")).map_or(0, |log| log.matches("latestReviews").count())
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
            .env("KTRLR_HC", self.path(&format!("hc{}", std::env::consts::EXE_SUFFIX)))
            .env("KTRLR_SSH", self.path(&format!("ssh{}", std::env::consts::EXE_SUFFIX)))
            .env("PATH", self.path_with_bin())
            .env("KTRLR_HC_SESSION", "ktrl-test")
            // The daemon marks a claude chat's folder trusted in Claude Code's config; keep that off the real ~/.claude.json.
            .env("CLAUDE_CONFIG_DIR", root.join("claude"))
            // Likewise pi's sessions, which a session switch writes.
            .env("PI_CODING_AGENT_DIR", root.join("pi"))
            .env("CODEX_HOME", root.join("codex"))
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
        assert_eq!(output.status.code(), Some(0), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
        parse_line(&output.stdout)
    }
}

impl Scratch {
    /// The argv that reaches this daemon's protocol on stdin and stdout, the
    /// same relay a remote machine runs as `ssh <host> ktrl daemon stdio`. A
    /// test hands it to the local daemon as a machine's transport, so a second
    /// machine needs no ssh: `run-env` keeps it free of a shell.
    pub fn stdio_argv(&self) -> Vec<String> {
        self.stdio_argv_with(&[])
    }

    /// [`Scratch::stdio_argv`] with more variables for the daemon it starts, such as the test hooks
    /// `KTRLR_TEST_VERSION` and `KTRLR_TEST_SURFACE_DROP`, which make it answer as an older daemon.
    pub fn stdio_argv_with(&self, env: &[(&str, &str)]) -> Vec<String> {
        let root: &Path = self.dir.path();
        let hc = self.path(&format!("hc{}", std::env::consts::EXE_SUFFIX));
        let var = |key: &str, value: &Path| format!("{key}={}", value.display());
        vec![
            self.path(&format!("run-env{}", std::env::consts::EXE_SUFFIX)).display().to_string(),
            "-u".into(),
            "XDG_RUNTIME_DIR".into(),
            "-u".into(),
            "KTRLR_SESSION".into(),
            var("KTRLR_DATA_HOME", &root.join("data")),
            var("KTRLR_APP_HOME", &root.join("config")),
            var("KTRLR_SOCKET", &root.join("s.sock")),
            var("KTRLR_HC", &hc),
            var("CLAUDE_CONFIG_DIR", &root.join("claude")),
            var("PI_CODING_AGENT_DIR", &root.join("pi")),
            "KTRLR_HC_SESSION=ktrl-test".into(),
            format!("PATH={}", self.path_with_bin().to_string_lossy()),
            format!("KTRLR_DAEMON_EXIT_WITH={}", std::process::id()),
        ]
        .into_iter()
        .chain(env.iter().map(|(key, value)| format!("{key}={value}")))
        .chain([KTRL.into(), "daemon".into(), "stdio".into()])
        .collect()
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
        self.seed_session_running(id, name, path, remote, None, state, None);
    }

    /// Like `seed_session`, for a session whose agent command is `agent`.
    /// `conversation` is the id the main agent started on, as session.open records it.
    pub fn seed_agent_session(&self, id: &str, name: &str, path: &str, agent: &str, state: sessions::State, conversation: Option<&str>) {
        self.seed_session_running(id, name, path, "", Some(agent.into()), state, conversation);
    }

    fn seed_session_running(&self, id: &str, name: &str, path: &str, remote: &str, agent: Option<String>, state: sessions::State, conversation: Option<&str>) {
        std::fs::create_dir_all(self.path("data")).unwrap();
        let mut store = sessions::SessionStore::open(&self.path("data/sessions.db")).unwrap();
        let mut session = sessions::new_session(id.into(), name.into(), path.into(), remote.into(), false, Default::default(), sessions::Timestamp::now());
        session.state = state;
        session.launch = sessions::Launch { terminals: Vec::new(), commands: Default::default(), branch: None };
        store.save(&session).unwrap();
        // The agent is a row of its own, as the earlier daemon's migration left it.
        if let Some(command) = &agent {
            let program = command.split_whitespace().next().and_then(|word| std::path::Path::new(word).file_name()).map_or("claude".to_owned(), |name| name.to_string_lossy().into_owned());
            let agent = sessions::AgentRecord {
                session: id.into(),
                name: program,
                command: command.clone(),
                identity: None,
                conversation: conversation.map(str::to_owned),
                view: "terminal".into(),
                mode: None,
                model: None,
                effort: None,
                state: if state == sessions::State::Active { sessions::AgentState::Running } else { sessions::AgentState::Stopped },
                created_at: session.created_at,
                active_at: session.created_at,
            };
            store.upsert_agent(&agent).unwrap();
        }
    }

    /// Writes an epic `t-epic0001` and a task `t-same0001` under it before this daemon starts, so two machines hold the same ids.
    /// The task has `status`, and `title` names both.
    pub fn seed_tasks(&self, title: &str, status: ktrlr_tasks::Status) {
        use ktrlr_tasks::{ItemType, ItemUpdate, NewItem};
        std::fs::create_dir_all(self.path("data")).unwrap();
        let mut ids = vec!["t-same0001".to_owned(), "t-epic0001".to_owned()];
        let mut store = ktrlr_tasks::TaskStore::open(&self.path("data/ktrlr.db")).unwrap().with_ids(move |_| ids.pop().expect("a seeded id"));
        let item = |kind, title: &str, parent_id: Option<String>| NewItem {
            kind,
            title: title.to_owned(),
            desc: String::new(),
            parent_id,
            repo: String::new(),
            tags: Vec::new(),
            session_id: String::new(),
            props: Default::default(),
        };
        store.create(item(ItemType::Epic, &format!("{title} epic"), None)).unwrap();
        store.create(item(ItemType::Task, title, Some("t-epic0001".to_owned()))).unwrap();
        store.update("t-same0001", ItemUpdate { status: Some(status), ..ItemUpdate::default() }).unwrap();
    }

    /// A finished `command` run of this daemon with one step and one log line, written before the daemon starts.
    pub fn seed_run(&self, id: &str, title: &str, cwd: &str, status: runs::Status, at: i64) {
        std::fs::create_dir_all(self.path("data")).unwrap();
        let mut store = runs::RunStore::open(&self.path("data/runs.db")).unwrap();
        let now = runs::Timestamp(at);
        let run = runs::Run {
            id: id.into(),
            machine: "local".into(),
            kind: "command".into(),
            title: title.into(),
            status,
            links: runs::Links::default(),
            error: None,
            created_at: now,
            started_at: Some(now),
            ended_at: Some(now),
            tags: Vec::new(),
        };
        store.insert_run(&run).unwrap();
        let step = runs::Step {
            run_id: id.into(),
            idx: 0,
            title: title.into(),
            command: Some(vec!["echo".into(), title.into()]),
            cwd: Some(cwd.into()),
            env: Default::default(),
            status: runs::StepStatus::Succeeded,
            exit_code: Some(0),
            started_at: Some(now),
            ended_at: Some(now),
        };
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
        self.write_daemon_json(&link_config(name, argv, link));
    }

    /// The link state of machine `name` in `machine list`.
    pub fn link_state(&self, name: &str) -> String {
        let listed = self.json(&["machine", "list"]);
        listed["machines"].as_array().unwrap().iter().find(|m| m["name"] == name).and_then(|m| m["link"].as_str()).unwrap_or("").to_owned()
    }

    /// Waits until machine `name`'s link is `state` and returns its row. A timeout names the row as last seen, with its error, so a link that kept
    /// failing says why.
    pub fn wait_for_link(&self, name: &str, state: &str) -> serde_json::Value {
        let deadline = Instant::now() + test_support::PATIENCE;
        loop {
            let listed = self.json(&["machine", "list"]);
            let row = listed["machines"].as_array().unwrap().iter().find(|m| m["name"] == name).cloned().unwrap_or_default();
            if row["link"] == state {
                return row;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {name} to be {state}; last seen: {row}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Short and under /tmp on Unix: the socket path must fit sun_path.
fn scratch_base() -> std::path::PathBuf {
    if cfg!(unix) { "/tmp".into() } else { std::env::temp_dir() }
}

/// A folder of its own for one test, removed when it drops.
pub fn folder(prefix: &str) -> TempDir {
    tempfile::Builder::new().prefix(prefix).tempdir_in(scratch_base()).unwrap()
}

/// `path` with its links resolved, as the daemon reports it. Windows' `canonicalize` adds the `\\?\` prefix, which
/// git cannot use and the daemon strips, so it goes here too.
pub fn canonical(path: &std::path::Path) -> std::path::PathBuf {
    let resolved = path.canonicalize().unwrap();
    match resolved.to_str().and_then(|p| p.strip_prefix(r"\\?\")) {
        Some(plain) => plain.into(),
        None => resolved,
    }
}

/// An absolute path on this OS that does not exist.
pub fn missing_path(name: &str) -> String {
    scratch_base().join("ktrlr-no-such-folder").join(name).to_string_lossy().into_owned()
}

/// The daemon.json that reaches machine `name` through `argv`. The production 5 s to connect is too short for a debug remote that
/// first starts its daemon on a loaded machine, and with the long backoff many tests set, that one miss is final.
pub fn link_config(name: &str, argv: &[String], mut link: serde_json::Value) -> serde_json::Value {
    if link.get("connect_ms").is_none() {
        link["connect_ms"] = serde_json::json!(45_000);
    }
    // A test sees in the log that a call waits in the hub.
    serde_json::json!({"machines": {name: {"argv": argv}}, "link": link, "log": "info,ktrlr_daemon::machines::conn=debug"})
}

/// An absolute folder that exists, for a record that only needs a path.
pub fn any_folder() -> String {
    scratch_base().to_string_lossy().into_owned()
}

/// A child process that runs for a minute unless killed, on any OS.
pub fn long_child() -> std::process::Child {
    let mut command = if cfg!(windows) {
        let mut ping = Command::new("ping");
        ping.args(["-n", "60", "127.0.0.1"]);
        ping
    } else {
        let mut sleep = Command::new("sleep");
        sleep.arg("60");
        sleep
    };
    spawn::spawn(command.stdout(Stdio::null())).unwrap()
}

impl Scratch {
    /// The argv of a daemon that answers `hello` and `events.subscribe` and nothing else (`fake-daemon` in testing/fake.rs).
    /// It prints `banner` first and claims `generation`. Its machine id is `id` until a test writes another into `fake-remote.id`.
    pub fn fake_daemon(&self, id: &str, banner: &str, generation: u32) -> Vec<String> {
        self.write_file("fake-remote.id", id);
        self.write_file("fake-remote.banner", banner);
        let tool = self.install_tool("fake-daemon");
        [tool, self.path("fake-remote.id"), self.path("fake-remote.banner")].iter().map(|p| p.display().to_string()).chain([generation.to_string()]).collect()
    }

    /// A machine argv that exits at once with a failure.
    pub fn failing_argv(&self) -> Vec<String> {
        vec![self.install_tool("false").display().to_string()]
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
        // The folder goes with this value, and a failed test is hard to explain without the daemon's side.
        if std::thread::panicking() {
            let log = std::fs::read_to_string(self.path("data/daemon.log")).unwrap_or_default();
            let last: Vec<&str> = log.lines().rev().take(60).collect();
            eprintln!("--- {} (last lines)", self.path("data/daemon.log").display());
            last.iter().rev().for_each(|line| eprintln!("{line}"));
        }
        let _ = run_with_deadline(self.command(&["daemon", "stop"]));
    }
}

pub fn parse_line(bytes: &[u8]) -> serde_json::Value {
    let text = String::from_utf8_lossy(bytes);
    assert_eq!(text.trim_end().lines().count(), 1, "expected one line, got {text:?}");
    serde_json::from_str(text.trim()).unwrap()
}

/// Runs the command to the end, or kills it after 60 s.
pub fn run_with_deadline(mut command: Command) -> Output {
    let mut child = spawn::spawn(command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped())).unwrap();
    // Drain both pipes on threads so a full pipe cannot stall the child.
    let out = spawn::Drain::start(child.stdout.take());
    let err = spawn::Drain::start(child.stderr.take());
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
    // Bounded: a process that holds a pipe after the command ended must not hold up the test (t-tg1bjckz).
    Output { status, stdout: out.finish().0, stderr: err.finish().0 }
}
