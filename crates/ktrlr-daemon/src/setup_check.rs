//! `setup.check`: the pieces this machine needs for ktrlr, each checked with its own deadline.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use ktrlr_ops::agent::setup::{Check, CheckFix, CheckState, SetupCheck, SetupCheckIn, SetupCheckOut};
use ktrlr_ops::core::machines::LOCAL;
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::json;

use crate::config::{AgentWiring, wirable};
use crate::{Inner, Router, lock};

const DEADLINE: Duration = Duration::from_secs(2);
/// `ktrl mcp` starts a process and connects to this daemon: give it longer.
const MCP_DEADLINE: Duration = Duration::from_secs(5);
/// A login shell reads the person's profile, which can be slow.
const SHELL_DEADLINE: Duration = Duration::from_secs(5);

fn check(key: impl Into<String>, title: impl Into<String>, state: CheckState, detail: impl Into<String>) -> Check {
    Check { key: key.into(), title: title.into(), state, detail: detail.into(), fix: None }
}

/// Runs `f` on its own thread and gives up waiting after `limit`; the thread finishes on its own.
fn within<T: Send + 'static>(limit: Duration, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(limit).ok()
}

fn timed_out(id: &str, title: &str, limit: Duration) -> Check {
    check(id, title, CheckState::Warn, format!("no answer within {}s", limit.as_secs()))
}

fn run(inner: &Arc<Inner>, input: SetupCheckIn) -> Result<SetupCheckOut, RpcError> {
    if input.machine != LOCAL {
        return Err(RpcError::new(ErrorKind::Invalid, format!("this daemon serves machine {LOCAL}, not {:?}", input.machine)).hint("the hub forwards a setup check to its machine"));
    }
    let config = lock(&inner.config).clone();
    let config_error = inner.state().config_error.clone();
    let mut checks = vec![check("daemon", "ktrl daemon", CheckState::Ok, format!("{} on {}", env!("CARGO_PKG_VERSION"), inner.machines.machine_id))];
    checks.push(match (config_error, crate::default_migrate::leftover_root_problem(inner)) {
        (Some(e), _) => check("config", "daemon.json", CheckState::Fail, format!("not applied, the last good one runs: {e}")),
        (None, Some(problem)) => check("config", "daemon.json", CheckState::Warn, problem),
        (None, None) => check("config", "daemon.json", CheckState::Ok, "loaded"),
    });
    checks.push(core(inner));

    let programs: Vec<(String, String)> = config.agents.profiles.iter().map(|(name, p)| (name.clone(), crate::agent_sessions::agent_name(&p.command))).collect();
    let mut wanted: Vec<String> = programs.iter().map(|(_, program)| program.clone()).collect();
    wanted.push("ktrl".into());
    wanted.sort();
    wanted.dedup();
    let asked = wanted.clone();
    let found = within(SHELL_DEADLINE, move || crate::machines::which_all(&asked));
    let path_of = |program: &str| -> Option<Option<String>> {
        let Some(Ok(found)) = &found else { return None };
        wanted.iter().position(|w| w == program).map(|i| found[i].clone())
    };
    for (name, program) in &programs {
        let id = format!("agent:{name}");
        let title = format!("Agent {name}");
        checks.push(match path_of(program) {
            None => timed_out(&id, &title, SHELL_DEADLINE),
            Some(Some(path)) => check(id, title, CheckState::Ok, path),
            Some(None) => check(id, title, CheckState::Fail, format!("{program} is not on the PATH of a login shell here")),
        });
    }
    let registry = inner.agent_drivers.registry();
    let agents: Vec<String> = config.agents.profiles.keys().map(|name| crate::conversation::agent_key(&config.agents, name)).collect();
    checks.extend(wiring(|agent| crate::agents::wiring_in_use(&config, &registry, agent, agent), &agents));
    checks.push(match path_of("ktrl") {
        None => timed_out("ktrl", "ktrl on PATH", SHELL_DEADLINE),
        Some(Some(path)) => check("ktrl", "ktrl on PATH", CheckState::Ok, path),
        Some(None) => check("ktrl", "ktrl on PATH", CheckState::Warn, "agents and people call ktrl by name; add its folder to PATH"),
    });
    checks.push(repos(&config.workspaces));
    checks.push(drive(config.drive.root.as_deref()));
    Ok(SetupCheckOut { machine: LOCAL.to_owned(), checks })
}

fn core(inner: &Arc<Inner>) -> Check {
    let terminals = inner.terminals.clone();
    let reached = within(DEADLINE, move || terminals.list(&Default::default(), false).map(|t| t.len()));
    let version =
        inner.machines.catalog().and_then(|catalog| within(DEADLINE, move || catalog.hc(&["--version"], None, DEADLINE).ok()).flatten()).filter(|o| o.code == 0).map(|o| o.stdout.trim().to_owned());
    let version = version.unwrap_or_else(|| "herdr-core".into());
    match reached {
        None => timed_out("core", "herdr-core", DEADLINE),
        Some(Ok(n)) => check("core", "herdr-core", CheckState::Ok, format!("{version}, {n} terminals")),
        Some(Err(e)) => check("core", "herdr-core", CheckState::Fail, format!("cannot reach it: {}", e.message)),
    }
}

fn wiring(in_use: impl Fn(&str) -> AgentWiring, agents: &[String]) -> Vec<Check> {
    let mut out = Vec::new();
    for (agent, can) in wirable() {
        let w = in_use(agent);
        let used = agents.iter().any(|a| a == agent);
        let id = format!("wiring:{agent}");
        let title = format!("ktrl in {agent} sessions");
        if !w.mcp && !w.skills {
            if used {
                let mut c = check(id, title, CheckState::Warn, format!("{agent} sessions start without ktrl's tools and skills"));
                c.fix = Some(CheckFix { label: "Wire it".into(), op: "agent.wire".into(), input: json!({"agent": agent, "mcp": can.mcp, "skills": can.skills}) });
                out.push(c);
            }
            continue;
        }
        if !w.mcp {
            out.push(check(id, title, CheckState::Ok, "skills"));
            continue;
        }
        let parts = if w.skills { "tools and skills" } else { "tools" };
        out.push(match within(MCP_DEADLINE, mcp_tools) {
            None => timed_out(&id, &title, MCP_DEADLINE),
            Some(Ok(n)) => check(id, title, CheckState::Ok, format!("{parts}; ktrl mcp serves {n} tools")),
            Some(Err(e)) => check(id, title, CheckState::Fail, format!("ktrl mcp does not answer: {e}")),
        });
    }
    out
}

/// Starts `ktrl mcp` as a wired agent would and counts the tools it lists.
fn mcp_tools() -> Result<usize, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut child = spawn::spawn(Command::new(&exe).arg("mcp").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())).map_err(|e| format!("cannot start {}: {e}", exe.display()))?;
    let mut stdin = child.stdin.take().expect("piped");
    let lines = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "ktrl-setup-check", "version": "0"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    ];
    let wrote = lines.iter().try_for_each(|l| writeln!(stdin, "{l}"));
    let answer = wrote.map_err(|e| e.to_string()).and_then(|()| {
        let reader = BufReader::new(child.stdout.take().expect("piped"));
        for line in reader.lines() {
            let line = line.map_err(|e| e.to_string())?;
            let Ok(reply) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
            if reply["id"] == 2 {
                return reply["result"]["tools"].as_array().map(Vec::len).ok_or_else(|| format!("tools/list answered {reply}"));
            }
        }
        Err("it exited before it listed its tools".into())
    });
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    answer
}

fn repos(folders: &[String]) -> Check {
    if folders.is_empty() {
        return check("repos", "Repo folders", CheckState::Warn, "none set: new sessions only offer repos you add by path (ktrl repo folder set)");
    }
    let found: Vec<_> = folders.iter().map(|f| crate::repo_folders::folder(f, true)).collect();
    let bad: Vec<String> = found.iter().filter_map(|f| f.problem.as_ref().map(|p| format!("{}: {p}", f.path))).collect();
    if !bad.is_empty() {
        return check("repos", "Repo folders", CheckState::Fail, bad.join("; "));
    }
    let total: usize = found.iter().map(|f| f.repos).sum();
    check("repos", "Repo folders", CheckState::Ok, format!("{total} repos in {}", folders.join(", ")))
}

fn drive(root: Option<&str>) -> Check {
    let Some(root) = root else { return check("drive", "Drive folder", CheckState::Skip, "default folder in the data home") };
    let path = crate::paths::expand_home(root);
    if !path.is_dir() {
        return check("drive", "Drive folder", CheckState::Fail, format!("{root} is not a folder here"));
    }
    match writable(&path) {
        Ok(()) => check("drive", "Drive folder", CheckState::Ok, root.to_owned()),
        Err(e) => check("drive", "Drive folder", CheckState::Fail, format!("cannot write in {root}: {e}")),
    }
}

fn writable(dir: &Path) -> std::io::Result<()> {
    let probe = dir.join(format!(".ktrl-setup-check-{}", std::process::id()));
    std::fs::write(&probe, b"")?;
    std::fs::remove_file(probe)
}

pub fn setup_handlers(router: &mut Router) {
    router.bind_free::<SetupCheck>(|inner, _, input| run(inner, input));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_in_use_without_wiring_offers_the_fix() {
        let checks = wiring(|_| AgentWiring::default(), &["claude".to_owned()]);
        assert_eq!(checks.len(), 1, "unused agents are not listed");
        assert_eq!(checks[0].state, CheckState::Warn);
        assert_eq!(checks[0].fix.as_ref().unwrap().input, json!({"agent": "claude", "mcp": true, "skills": true}));
    }

    #[test]
    fn repo_folders_and_drive_say_what_is_wrong() {
        assert_eq!(repos(&[]).state, CheckState::Warn);
        assert_eq!(repos(&["/no/such/ktrlr".into()]).state, CheckState::Fail);
        assert_eq!(drive(None).state, CheckState::Skip);
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(drive(dir.path().to_str()).state, CheckState::Ok);
        assert_eq!(drive(Some("/no/such/ktrlr")).state, CheckState::Fail);
    }
}
