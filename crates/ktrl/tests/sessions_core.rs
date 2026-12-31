//! A session through `ktrl` on a real herdr-core: create, live status, read,
//! send, recycle, and the rules' setup commands. The agent is a script that reports status with OSC 7501 the
//! way Claude Code and Codex do. Without the pinned core the test prints why
//! and passes; `KTRLR_REQUIRE_CORE=1` makes that a failure.

mod common;

use std::path::PathBuf;
use std::process::{Command, Stdio};

use test_support::{CoreSession, wait_for};

use common::Scratch;
use serde_json::Value;

const AGENT_SH: &str = r#"#!/bin/sh
st() { printf '\033]7501;state=%s:app=fake\033\\' "$1"; }
st idle
while IFS= read -r line; do
  st working
  echo "got: $line"
  if [ "$line" = block ]; then st blocked; else st idle; fi
done
"#;

/// AGENT_SH for Windows, where the daemon starts agents through PowerShell.
const AGENT_PS1: &str = r#"function st($s) { [Console]::Write([char]27 + "]7501;state=" + $s + ":app=fake" + [char]27 + "\") }
st idle
while ($null -ne ($line = [Console]::ReadLine())) {
  st working
  Write-Output "got: $line"
  if ($line -eq 'block') { st blocked } else { st idle }
}
"#;

/// Writes the fake agent into `dir` and answers the command that starts it and the terminal name it gets.
fn fake_agent(dir: &std::path::Path) -> (String, &'static str) {
    if cfg!(windows) {
        let agent = dir.join("agent.ps1");
        std::fs::write(&agent, AGENT_PS1).unwrap();
        (format!("powershell -NoProfile -ExecutionPolicy Bypass -File '{}'", agent.display()), "powershell")
    } else {
        let agent = dir.join("agent.sh");
        std::fs::write(&agent, AGENT_SH).unwrap();
        (format!("sh {}", agent.display()), "sh")
    }
}

/// An agent that only waits: a shell of the OS.
const IDLE_AGENT: &str = if cfg!(windows) { "cmd" } else { "sh" };

fn pinned_hc() -> Option<PathBuf> {
    let hc = match std::env::var_os("KTRLR_TEST_HC") {
        Some(hc) => PathBuf::from(hc),
        None => core_client::pin::pinned_dir(&PathBuf::from(std::env::var_os("HOME")?)).join(format!("hc{}", std::env::consts::EXE_SUFFIX)),
    };
    let version = spawn::output(Command::new(&hc).arg("--version").stdin(Stdio::null())).ok()?;
    String::from_utf8_lossy(&version.stdout).contains(core_client::pin::pinned_version()).then_some(hc)
}

struct Run<'a> {
    scratch: &'a Scratch,
    core: &'a CoreSession,
}

/// Stops the daemon before `CoreSession` stops core: a daemon still running then reconnects, and its `hc connect`
/// starts the session's server again, which then outlives the test (dozens of `tku` and `tkd` cores piled up).
impl Drop for Run<'_> {
    fn drop(&mut self) {
        let _ = spawn::output(self.scratch.command(&["daemon", "stop"]).stdin(Stdio::null()));
    }
}

impl Run<'_> {
    fn json(&self, args: &[&str]) -> Value {
        let mut command = self.scratch.command(args);
        command.env("KTRLR_HC", &self.core.hc).env("KTRLR_HC_SESSION", &self.core.name);
        if cfg!(unix) {
            command.env("SHELL", "/bin/sh");
        }
        let output = spawn::output(command.stdin(Stdio::null())).unwrap();
        assert_eq!(output.status.code(), Some(0), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn agent_status(&self) -> Value {
        self.json(&["session", "list"])["sessions"][0]["terminals"][0]["status"].clone()
    }
}

fn core_or_skip() -> Option<PathBuf> {
    let hc = pinned_hc();
    if hc.is_none() {
        assert!(std::env::var("KTRLR_REQUIRE_CORE").as_deref() != Ok("1"), "KTRLR_REQUIRE_CORE=1 but there is no pinned core");
        eprintln!("skipping: no pinned herdr-core");
    }
    hc
}

#[test]
fn a_session_runs_its_agent_in_core_and_reports_its_status() {
    let Some(hc) = core_or_skip() else { return };
    let scratch = Scratch::new();
    let core = CoreSession::new(hc, format!("tks{}", std::process::id()));
    let run = Run { scratch: &scratch, core: &core };

    let folder = scratch.dir.path().join("work");
    std::fs::create_dir(&folder).unwrap();
    test_support::git(&folder, &["init", "-q"]);
    let (agent_command, agent_name) = fake_agent(scratch.dir.path());

    let created = run.json(&["session", "create", "demo", "--path", folder.to_str().unwrap(), "--agent", &agent_command, "--wait"]);
    let names: Vec<&str> = created["terminals"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, [agent_name, "shell"]);

    wait_for("the agent's first report", || run.agent_status() == "idle");
    let sent = run.json(&["session", "send", "demo", "hello", "--wait", "--timeout", "15"]);
    assert_eq!(sent["address"], created["terminals"][0]["address"]);
    wait_for("the reply on screen", || run.json(&["session", "read", "demo"])["text"].as_str().unwrap().contains("got: hello"));
    wait_for("an unseen finished turn", || run.agent_status() == "done");

    run.json(&["session", "send", "demo", "block"]);
    wait_for("blocked", || run.agent_status() == "blocked");
    assert_eq!(run.json(&["session", "show", "demo"])["status"], "blocked");

    let recycled = run.json(&["session", "recycle", "demo"]);
    assert_eq!(recycled["state"], "recycled");
    let left = run.json(&["terminal", "list", "--label", &format!("ktrlr.session={}", created["id"].as_str().unwrap())]);
    assert_eq!(left["terminals"].as_array().unwrap().len(), 0);
}

/// t-yelit0h4: a machine update stops the machine's older daemon so the new
/// ktrl takes over. Its sessions' terminals live in herdr-core, so they keep
/// running, and the new daemon finds the session active with the same
/// terminal, which still answers.
#[test]
fn stopping_the_daemon_leaves_its_sessions_terminals_running_in_core() {
    let Some(hc) = core_or_skip() else { return };
    let scratch = Scratch::new();
    let core = CoreSession::new(hc, format!("tkd{}", std::process::id()));
    let run = Run { scratch: &scratch, core: &core };
    let folder = scratch.dir.path().join("work");
    std::fs::create_dir(&folder).unwrap();
    test_support::git(&folder, &["init", "-q"]);
    let (agent_command, _) = fake_agent(scratch.dir.path());
    let created = run.json(&["session", "create", "kept", "--path", folder.to_str().unwrap(), "--agent", &agent_command, "--wait"]);
    wait_for("the agent's first report", || run.agent_status() == "idle");
    let before = run.json(&["daemon", "status"])["pid"].clone();

    assert_eq!(run.json(&["daemon", "stop"]), serde_json::json!({"stopped": true}));
    let after = run.json(&["session", "show", "kept"]);
    assert_ne!(run.json(&["daemon", "status"])["pid"], before, "a new daemon answers");
    assert_eq!(after["state"], "active", "{after}");
    assert_eq!(after["terminals"][0]["address"], created["terminals"][0]["address"], "the same agent terminal: {after}");
    run.json(&["session", "send", "kept", "still here"]);
    wait_for("the agent's reply", || run.json(&["session", "read", "kept"])["text"].as_str().unwrap().contains("got: still here"));
}

/// The daemon as `ktrl` starts it checks the sign-in of a terminal agent. A daemon with a fake core skips that check, so only
/// this test sees whether it runs.
#[cfg(unix)]
#[test]
fn a_signed_out_agent_in_core_gets_the_sign_in_label() {
    let Some(hc) = core_or_skip() else { return };
    let scratch = Scratch::new();
    let core = CoreSession::new(hc, format!("tkl{}", std::process::id()));
    let run = Run { scratch: &scratch, core: &core };
    let codex = scratch.dir.path().join("codex");
    std::fs::write(&codex, "#!/bin/sh\nif [ \"$1 $2\" = \"login status\" ]; then echo 'Not logged in'; exit 1; fi\nexec cat\n").unwrap();
    std::fs::set_permissions(&codex, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let folder = scratch.dir.path().join("work");
    std::fs::create_dir(&folder).unwrap();
    test_support::git(&folder, &["init", "-q"]);
    run.json(&["session", "create", "demo", "--path", folder.to_str().unwrap(), "--agent", codex.to_str().unwrap(), "--wait"]);
    wait_for("the sign-in label", || run.json(&["terminal", "list"])["terminals"].as_array().unwrap().iter().any(|t| t["labels"].get("ktrlr.startup-login").is_some()));
}

/// The fake core in the daemon tests cannot show what core reports when a kept terminal's program ends; this does.
#[test]
fn a_failed_setup_command_in_core_fails_its_step_and_the_agent_still_starts() {
    let Some(hc) = core_or_skip() else { return };
    let scratch = Scratch::new();
    let core = CoreSession::new(hc, format!("tku{}", std::process::id()));
    let run = Run { scratch: &scratch, core: &core };
    scratch.write_daemon_json(&serde_json::json!({"rules": [{"pattern": "", "setup": ["echo one", "exit 7", "echo never"]}]}));

    let folder = scratch.dir.path().join("work");
    std::fs::create_dir(&folder).unwrap();
    test_support::git(&folder, &["init", "-q"]);
    let created = run.json(&["session", "create", "demo", "--path", folder.to_str().unwrap(), "--agent", IDLE_AGENT, "--wait"]);
    assert_eq!(created["state"], "active", "{created}");

    let detail = run.json(&["run", "show", created["run_id"].as_str().unwrap()]);
    let setup = detail["steps"].as_array().unwrap().iter().find(|s| s["title"] == "Setup commands").unwrap_or_else(|| panic!("{detail}"));
    assert_eq!((setup["status"].as_str(), setup["exit_code"].as_i64()), (Some("failed"), Some(7)), "{detail}");
    let names: Vec<&str> = created["terminals"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, [IDLE_AGENT, "shell"], "the agent starts after a failed setup");
}

/// A session with only a shell, which core starts with its own default shell, so it runs on every OS.
#[test]
fn a_shell_only_session_runs_in_core_and_answers_a_command() {
    let Some(hc) = core_or_skip() else { return };
    let scratch = Scratch::new();
    let core = CoreSession::new(hc, format!("tkh{}", std::process::id()));
    let run = Run { scratch: &scratch, core: &core };
    let folder = scratch.dir.path().join("work");
    std::fs::create_dir(&folder).unwrap();
    test_support::git(&folder, &["init", "-q"]);

    let created = run.json(&["session", "create", "plain", "--path", folder.to_str().unwrap(), "--no-agent", "--wait"]);
    assert_eq!(created["state"], "active", "{created}");
    let names: Vec<&str> = created["terminals"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["shell"]);

    // The typed line holds "echo"; only the shell's answer is a line of the word alone.
    wait_for("the shell's prompt", || !run.json(&["session", "read", "plain", "--terminal", "shell"])["text"].as_str().unwrap().trim().is_empty());
    run.json(&["session", "send", "plain", "echo ktrlr-answers", "--terminal", "shell"]);
    wait_for("the shell's answer", || run.json(&["session", "read", "plain", "--terminal", "shell"])["text"].as_str().unwrap().lines().any(|l| l.trim() == "ktrlr-answers"));

    let recycled = run.json(&["session", "recycle", "plain"]);
    assert_eq!(recycled["state"], "recycled");

    let state = test_support::core_state_dir(&core.name);
    assert!(state.as_ref().is_none_or(|dir| dir.is_dir()), "core keeps its state in {state:?}; the check below would see nothing");
    drop(run);
    drop(core);
    assert!(state.is_none_or(|dir| !dir.exists()), "the test's core session leaves no state folder behind");
}

/// An agent that never goes quiet: it redraws a counter every 20 ms, as a spinner or a streamed answer does.
const BUSY_AGENT_SH: &str = r#"#!/bin/sh
printf '\033]7501;state=working:app=fake\033\\'
i=0
while :; do
  i=$((i+1))
  printf '\rtick %d' "$i"
  sleep 0.02
done
"#;

/// The time from typing `marker` into `channel` to its echo coming back from core.
fn echo_time(core: &core_client::Core, channel: u32, stream: &async_channel::Receiver<core_client::Stream>, marker: &str) -> std::time::Duration {
    let typed = std::time::Instant::now();
    // A newline each time: a canonical-mode tty stops echoing once a line passes MAX_CANON (1024 bytes on macOS).
    core.input(channel, format!("{marker}\r").as_bytes());
    let mut seen = Vec::new();
    loop {
        match stream.recv_blocking() {
            Ok(core_client::Stream::Data(data)) => {
                core.credit(channel, data.len());
                seen.extend(data);
                if String::from_utf8_lossy(&seen).contains(marker) {
                    return typed.elapsed();
                }
            }
            Ok(_) => {}
            Err(e) => panic!("the typing terminal's stream ended: {e}"),
        }
    }
}

/// Count, median, p90 and max in milliseconds, to a tenth: a local echo often takes under 1 ms.
fn spread(mut times: Vec<std::time::Duration>) -> String {
    if times.is_empty() {
        return "n=0".into();
    }
    times.sort_unstable();
    let at = |q: f64| times[((times.len() - 1) as f64 * q) as usize].as_secs_f64() * 1000.0;
    format!("n={} median={:.1} p90={:.1} max={:.1}", times.len(), at(0.5), at(0.9), at(1.0))
}

/// t-hwy9pclj: a measurement for a person to read, not a check. It times `session read` of an agent that never goes quiet,
/// and core's `terminal.read` of a long history, and meanwhile the echo of keys typed into another terminal over a
/// connection of their own, as the app types. Run with `--ignored --nocapture`.
#[test]
#[ignore = "a measurement: run by hand with --ignored --nocapture"]
fn measure_reads_beside_typing() {
    let Some(hc) = core_or_skip() else { return };
    let scratch = Scratch::new();
    let core = CoreSession::new(hc.clone(), format!("tkm{}", std::process::id()));
    let run = Run { scratch: &scratch, core: &core };
    let folder = scratch.dir.path().join("work");
    std::fs::create_dir(&folder).unwrap();
    test_support::git(&folder, &["init", "-q"]);
    let agent = scratch.dir.path().join("busy.sh");
    std::fs::write(&agent, BUSY_AGENT_SH).unwrap();
    run.json(&["session", "create", "busy", "--path", folder.to_str().unwrap(), "--agent", &format!("sh {}", agent.display()), "--wait"]);
    wait_for("the busy agent's ticks", || run.json(&["session", "read", "busy"])["text"].as_str().unwrap().contains("tick"));

    let mut connect = Command::new(&hc);
    connect.env("HC_SESSION", &core.name);
    let typer = core_client::Core::connect(connect, core_client::ConnectOptions::default()).unwrap();
    let cat = typer.run(&core_client::types::RunSpec::new(vec!["cat".into()])).unwrap();
    let attached = typer.attach(&cat, 80, 24, serde_json::json!({}), false).unwrap();
    let (channel, stream) = (attached.channel, attached.stream);
    let mut n = 0;
    let mut echo = || {
        n += 1;
        echo_time(&typer, channel, &stream, &format!("k{n}x"))
    };
    let baseline: Vec<_> = (0..30).map(|_| echo()).collect();
    eprintln!("echo, nothing else running: {}", spread(baseline));

    let reads = std::sync::Mutex::new(Vec::new());
    let done = std::sync::atomic::AtomicBool::new(false);
    let mut during = Vec::new();
    std::thread::scope(|s| {
        s.spawn(|| {
            for _ in 0..5 {
                let at = std::time::Instant::now();
                run.json(&["session", "read", "busy", "--lines", "50"]);
                reads.lock().unwrap().push(at.elapsed());
            }
            done.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        while !done.load(std::sync::atomic::Ordering::SeqCst) {
            during.push(echo());
        }
    });
    eprintln!("session read of the busy agent: {}", spread(reads.into_inner().unwrap()));
    eprintln!("echo during those reads: {}", spread(during));

    let long = typer.run(&core_client::types::RunSpec::new(vec!["sh".into(), "-c".into(), "seq 1 300000; sleep 600".into()])).unwrap();
    wait_for("the long history", || typer.read(&long, 0).ok().is_some_and(|r| r.text.contains("300000")));
    let reader_core = {
        let mut c = Command::new(&hc);
        c.env("HC_SESSION", &core.name);
        core_client::Core::connect(c, core_client::ConnectOptions::default()).unwrap()
    };
    for lines in [50usize, 1000, 5000, 20000] {
        let reads = std::sync::Mutex::new(Vec::new());
        let done = std::sync::atomic::AtomicBool::new(false);
        let mut during = Vec::new();
        std::thread::scope(|s| {
            s.spawn(|| {
                for _ in 0..3 {
                    let at = std::time::Instant::now();
                    reader_core.read(&long, lines).unwrap();
                    reads.lock().unwrap().push(at.elapsed());
                }
                done.store(true, std::sync::atomic::Ordering::SeqCst);
            });
            while !done.load(std::sync::atomic::Ordering::SeqCst) {
                during.push(echo());
            }
        });
        eprintln!("core terminal.read --lines {lines}: {}; echo meanwhile: {}", spread(reads.into_inner().unwrap()), spread(during));
    }
    let _ = typer.kill(&long);
    let _ = typer.kill(&cat);
}

#[cfg(unix)]
/// A full-screen TUI in the shape of Claude Code's: the alternate screen, a whole-screen redraw on each key it reads
/// (one byte at a time, as a person types) and on a 50 ms spinner. It ignores Enter and keeps the input line, so a
/// marker stays on screen even when core sends only the latest frame.
const TUI_PY: &str = r#"import os, select, sys, termios, tty
tty.setraw(0)
os.write(1, b'\033[?1049h\033[?25l\033]7501;state=working:app=fake\033\\')
line, spin = '', 0
def draw():
    rows = ['\033[%d;1H%s\033[K' % (r + 1, ('row %d spin %d ' % (r, spin) + '#' * 80)[:80]) for r in range(22)]
    rows.append('\033[23;1H> %s\033[K' % line[-60:])
    os.write(1, ''.join(rows).encode())
draw()
while True:
    ready, _, _ = select.select([0], [], [], 0.05)
    if ready:
        key = os.read(0, 1)
        if not key:
            break
        if key != b'\r':
            line += key.decode('latin-1')
    else:
        spin += 1
    draw()
"#;

/// A full-screen program that scrolls on the mouse wheel, as Claude Code's does, and logs all it reads to argv 1.
#[cfg(unix)]
const SCROLLING_TUI_PY: &str = r#"import os, re, sys, tty
tty.setraw(0)
os.write(1, b'\033[?1049h\033[?1000h\033[?1006h\033]7501;state=idle:app=fake\033\\')
log, top = open(sys.argv[1], 'ab', buffering=0), 350
while True:
    os.write(1, ''.join('\033[%d;1H\033[Kline %d of the demo' % (r + 1, top + r) for r in range(20)).encode())
    data = os.read(0, 4096)
    if not data:
        break
    log.write(data)
    for button in re.findall(rb'\033\[<(64|65);', data):
        top = max(1, min(350, top + (-3 if button == b'64' else 3)))
"#;

/// Core reads the history of a full-screen program by scrolling it and holds the keyboard meanwhile, so a person who
/// types there waits a second or more. The daemon reads only the screen of such a program.
#[cfg(unix)]
#[test]
fn a_read_never_scrolls_a_full_screen_agent() {
    let Some(hc) = core_or_skip() else { return };
    let scratch = Scratch::new();
    let core = CoreSession::new(hc, format!("tkf{}", std::process::id()));
    let run = Run { scratch: &scratch, core: &core };
    let folder = scratch.dir.path().join("work");
    std::fs::create_dir(&folder).unwrap();
    test_support::git(&folder, &["init", "-q"]);
    let (tui, log) = (scratch.dir.path().join("tui.py"), scratch.dir.path().join("input.log"));
    std::fs::write(&tui, SCROLLING_TUI_PY).unwrap();
    let created = run.json(&["session", "create", "tui", "--path", folder.to_str().unwrap(), "--agent", &format!("python3 {} {}", tui.display(), log.display()), "--wait"]);
    let address = created["terminals"][0]["address"].as_str().unwrap();
    wait_for("the program's screen", || run.json(&["terminal", "read", address, "--lines", "0"])["text"].as_str().unwrap().contains("line 369"));

    for args in [&["session", "read", "tui"][..], &["session", "read", "tui", "--lines", "50"], &["terminal", "read", address, "--lines", "50"]] {
        let read = run.json(args);
        assert!(read["text"].as_str().unwrap().contains("line 350"), "{args:?}: {read}");
        assert_eq!(read["complete"], false, "{args:?}: history was asked for and is missing");
    }
    run.json(&["terminal", "keys", address, "x"]);
    wait_for("the key", || std::fs::read(&log).unwrap().contains(&b'x'));
    assert_eq!(String::from_utf8_lossy(&std::fs::read(&log).unwrap()), "x", "the reads sent the program no wheel");

    let shell = run.json(&["session", "send", "tui", "seq 1 300", "--terminal", "shell"]);
    let shell = shell["address"].as_str().unwrap();
    wait_for("a shell's history", || run.json(&["terminal", "read", shell, "--lines", "400"])["text"].as_str().unwrap().lines().any(|l| l.trim() == "7"));
}

#[cfg(unix)]
/// Busy loops that hold CPUs until dropped, also when the test panics.
struct Load(Vec<std::process::Child>);

#[cfg(unix)]
impl Load {
    fn start(count: usize, nice: u8) -> Self {
        let spin = |_| spawn::spawn(Command::new("nice").args(["-n", nice.to_string().as_str(), "yes"]).stdout(std::process::Stdio::null())).expect("start a load process");
        Load((0..count).map(spin).collect())
    }
}

#[cfg(unix)]
impl Drop for Load {
    fn drop(&mut self) {
        for child in &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[cfg(unix)]
fn load_average() -> String {
    spawn::output(Command::new("sysctl").args(["-n", "vm.loadavg"]).stdin(Stdio::null())).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned()).unwrap_or_default()
}

/// t-9c8mt2w9: a measurement for a person to read, not a check. Two late echoes in agent terminals (t-x4g4qo12,
/// applied_ms 746 and 255 at load 5-6) came while a gate build ran and once beside a slow session.read. This times the
/// echo of keys typed into a full-screen TUI agent over a connection of its own, as the app types, under each CPU load,
/// with no reads and then with a session.read loop on that same agent. Late echo with no reads under load points to
/// CPU starvation; echo that is late only with reads points to the reads. The loads: a few processes at nice 0 (the
/// load Hayden saw), every CPU at nice 10 (the gate's cargo runs under nice 10), and every CPU at nice 0.
/// Keys go in at a person's pace, one each 100 ms, so the loads and the reads run the whole time a cell types. Run with
/// `--ignored --nocapture`; KTRLR_MEASURE_KEYS sets the keys per cell (default 100, about 10 s).
#[cfg(unix)]
#[test]
#[ignore = "a measurement: run by hand with --ignored --nocapture"]
fn measure_tui_echo_under_load_with_and_without_reads() {
    let Some(hc) = core_or_skip() else { return };
    let python = spawn::output(Command::new("python3").args(["-c", "import sys; print(sys.executable)"]).stdin(Stdio::null())).expect("python3 to run the TUI");
    let python = String::from_utf8(python.stdout).unwrap().trim().to_owned();
    let keys: usize = std::env::var("KTRLR_MEASURE_KEYS").ok().and_then(|n| n.parse().ok()).unwrap_or(100);
    let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);

    let scratch = Scratch::new();
    let core = CoreSession::new(hc.clone(), format!("tkt{}", std::process::id()));
    let run = Run { scratch: &scratch, core: &core };
    let folder = scratch.dir.path().join("work");
    std::fs::create_dir(&folder).unwrap();
    test_support::git(&folder, &["init", "-q"]);
    let tui = scratch.dir.path().join("tui.py");
    std::fs::write(&tui, TUI_PY).unwrap();
    let created = run.json(&["session", "create", "tui", "--path", folder.to_str().unwrap(), "--agent", &format!("{python} {}", tui.display()), "--wait"]);
    let address = created["terminals"][0]["address"].as_str().unwrap().to_owned();
    wait_for("the TUI's first screen", || run.json(&["session", "read", "tui"])["text"].as_str().unwrap().contains("spin"));

    let mut connect = Command::new(&hc);
    connect.env("HC_SESSION", &core.name);
    let typer = core_client::Core::connect(connect, core_client::ConnectOptions::default()).unwrap();
    let attached = typer.attach(&address, 80, 24, serde_json::json!({}), false).unwrap();
    let (channel, stream) = (attached.channel, attached.stream);
    let mut n = 0;
    let mut echo = || {
        std::thread::sleep(std::time::Duration::from_millis(100)); // timing: a person's typing pace, not a wait for a state
        n += 1;
        echo_time(&typer, channel, &stream, &format!("k{n}x"))
    };
    for _ in 0..10 {
        echo();
    }

    let loads: [(&str, usize, u8); 4] = [("none", 0, 0), ("6 procs at nice 0", 6, 0), ("every CPU at nice 10", cpus, 10), ("every CPU at nice 0", cpus, 0)];
    eprintln!("{cpus} CPUs, {keys} keys per cell, one each 100 ms; echo = key typed to its redraw seen, in ms");
    for (name, count, nice) in loads {
        let _load = Load::start(count, nice);
        std::thread::sleep(std::time::Duration::from_secs(1)); // timing: lets the load processes reach their CPUs
        let quiet: Vec<_> = (0..keys).map(|_| echo()).collect();
        eprintln!("load {name} [{}], no reads: echo {}", load_average(), spread(quiet));

        let reads = std::sync::Mutex::new(Vec::new());
        let done = std::sync::atomic::AtomicBool::new(false);
        let mut during = Vec::new();
        std::thread::scope(|s| {
            s.spawn(|| {
                while !done.load(std::sync::atomic::Ordering::SeqCst) {
                    let at = std::time::Instant::now();
                    run.json(&["session", "read", "tui", "--lines", "50"]);
                    reads.lock().unwrap().push(at.elapsed());
                }
            });
            during = (0..keys).map(|_| echo()).collect();
            done.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        eprintln!("load {name} [{}], session.read loop: echo {}; reads {}", load_average(), spread(during), spread(reads.into_inner().unwrap()));
    }
    typer.detach(channel);
}
