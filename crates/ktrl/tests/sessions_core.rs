//! A session through `ktrl` on a real herdr-core: create, live status, read,
//! send, recycle, and the rules' setup commands. The agent is a script that reports status with OSC 7501 the
//! way Claude Code and Codex do. Without the pinned core the test prints why
//! and passes; `KTRLR_REQUIRE_CORE=1` makes that a failure.

mod common;

use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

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
    let version = Command::new(&hc).arg("--version").output().ok()?;
    String::from_utf8_lossy(&version.stdout).contains(core_client::pin::pinned_version()).then_some(hc)
}

/// Stops the test's own core session, also when the test panics.
struct CoreSession {
    hc: PathBuf,
    name: String,
}

impl Drop for CoreSession {
    fn drop(&mut self) {
        let _ = Command::new(&self.hc).args(["server", "stop"]).env("HC_SESSION", &self.name).output();
    }
}

struct Run<'a> {
    scratch: &'a Scratch,
    core: &'a CoreSession,
}

/// Stops the daemon before `CoreSession` stops core: a daemon still running then reconnects, and its `hc connect`
/// starts the session's server again, which then outlives the test (dozens of `tku` and `tkd` cores piled up).
impl Drop for Run<'_> {
    fn drop(&mut self) {
        let _ = self.scratch.command(&["daemon", "stop"]).output();
    }
}

impl Run<'_> {
    fn json(&self, args: &[&str]) -> Value {
        let mut command = self.scratch.command(args);
        command.env("KTRLR_HC", &self.core.hc).env("KTRLR_HC_SESSION", &self.core.name);
        if cfg!(unix) {
            command.env("SHELL", "/bin/sh");
        }
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn agent_status(&self) -> Value {
        self.json(&["session", "list"])["sessions"][0]["terminals"][0]["status"].clone()
    }

    fn wait_for(&self, what: &str, mut probe: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !probe() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(200));
        }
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
    let core = CoreSession { hc, name: format!("tks{}", std::process::id()) };
    let run = Run { scratch: &scratch, core: &core };

    let folder = scratch.dir.path().join("work");
    std::fs::create_dir(&folder).unwrap();
    assert!(Command::new("git").arg("-C").arg(&folder).args(["init", "-q"]).status().unwrap().success());
    let (agent_command, agent_name) = fake_agent(scratch.dir.path());

    let created = run.json(&["session", "create", "demo", "--path", folder.to_str().unwrap(), "--agent", &agent_command, "--wait"]);
    let names: Vec<&str> = created["terminals"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, [agent_name, "shell"]);

    run.wait_for("the agent's first report", || run.agent_status() == "idle");
    let sent = run.json(&["session", "send", "demo", "hello", "--wait", "--timeout", "15"]);
    assert_eq!(sent["address"], created["terminals"][0]["address"]);
    run.wait_for("the reply on screen", || run.json(&["session", "read", "demo"])["text"].as_str().unwrap().contains("got: hello"));
    run.wait_for("an unseen finished turn", || run.agent_status() == "done");

    run.json(&["session", "send", "demo", "block"]);
    run.wait_for("blocked", || run.agent_status() == "blocked");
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
    let core = CoreSession { hc, name: format!("tkd{}", std::process::id()) };
    let run = Run { scratch: &scratch, core: &core };
    let folder = scratch.dir.path().join("work");
    std::fs::create_dir(&folder).unwrap();
    assert!(Command::new("git").arg("-C").arg(&folder).args(["init", "-q"]).status().unwrap().success());
    let (agent_command, _) = fake_agent(scratch.dir.path());
    let created = run.json(&["session", "create", "kept", "--path", folder.to_str().unwrap(), "--agent", &agent_command, "--wait"]);
    run.wait_for("the agent's first report", || run.agent_status() == "idle");
    let before = run.json(&["daemon", "status"])["pid"].clone();

    assert_eq!(run.json(&["daemon", "stop"]), serde_json::json!({"stopped": true}));
    let after = run.json(&["session", "show", "kept"]);
    assert_ne!(run.json(&["daemon", "status"])["pid"], before, "a new daemon answers");
    assert_eq!(after["state"], "active", "{after}");
    assert_eq!(after["terminals"][0]["address"], created["terminals"][0]["address"], "the same agent terminal: {after}");
    run.json(&["session", "send", "kept", "still here"]);
    run.wait_for("the agent's reply", || run.json(&["session", "read", "kept"])["text"].as_str().unwrap().contains("got: still here"));
}

/// The fake core in the daemon tests cannot show what core reports when a kept terminal's program ends; this does.
#[test]
fn a_failed_setup_command_in_core_fails_its_step_and_the_agent_still_starts() {
    let Some(hc) = core_or_skip() else { return };
    let scratch = Scratch::new();
    let core = CoreSession { hc, name: format!("tku{}", std::process::id()) };
    let run = Run { scratch: &scratch, core: &core };
    scratch.write_daemon_json(&serde_json::json!({"rules": [{"pattern": "", "setup": ["echo one", "exit 7", "echo never"]}]}));

    let folder = scratch.dir.path().join("work");
    std::fs::create_dir(&folder).unwrap();
    assert!(Command::new("git").arg("-C").arg(&folder).args(["init", "-q"]).status().unwrap().success());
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
    let core = CoreSession { hc, name: format!("tkh{}", std::process::id()) };
    let run = Run { scratch: &scratch, core: &core };
    let folder = scratch.dir.path().join("work");
    std::fs::create_dir(&folder).unwrap();
    assert!(Command::new("git").arg("-C").arg(&folder).args(["init", "-q"]).status().unwrap().success());

    let created = run.json(&["session", "create", "plain", "--path", folder.to_str().unwrap(), "--no-agent", "--wait"]);
    assert_eq!(created["state"], "active", "{created}");
    let names: Vec<&str> = created["terminals"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["shell"]);

    // The typed line holds "echo"; only the shell's answer is a line of the word alone.
    run.wait_for("the shell's prompt", || !run.json(&["session", "read", "plain", "--terminal", "shell"])["text"].as_str().unwrap().trim().is_empty());
    run.json(&["session", "send", "plain", "echo ktrlr-answers", "--terminal", "shell"]);
    run.wait_for("the shell's answer", || run.json(&["session", "read", "plain", "--terminal", "shell"])["text"].as_str().unwrap().lines().any(|l| l.trim() == "ktrlr-answers"));

    let recycled = run.json(&["session", "recycle", "plain"]);
    assert_eq!(recycled["state"], "recycled");
}
