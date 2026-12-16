//! Agent terminals that herdr-core brings back after it loses them.
//!
//! herdr-core keeps every terminal ktrlr starts. When it loses one (its holder dies, the core stops, the computer
//! restarts), it runs the program again in place from the last resume command the program reported with OSC 7577, or
//! a shell when there is none. `ktrl hook agent-launch` reports `ktrl hook agent-revive` as that command and then
//! becomes the agent, so the report lasts exactly as long as the agent: core drops it when the agent exits, and keeps
//! it when the agent dies with the terminal. `agent-revive` asks the daemon for the agent's line on the conversation it
//! holds now (`session.revive`), reports itself again and becomes that agent.

use std::io::Write;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use ktrlr_proto::{ErrorKind, Paths, RpcError};
use serde_json::json;
use sha2::{Digest, Sha256};

/// The private token herdr-core gives each kept terminal's programs; a report without its MAC is ignored. An older
/// core, or one that cannot resume, sets none.
const TOKEN: &str = "OSC7577_TOKEN";

/// How long a revive waits for the daemon: after a restart, core may bring the terminals back before whatever starts
/// the daemon (the app, a hub's link) has run.
const DAEMON_WAIT: Duration = Duration::from_secs(600);

/// Reports this process as the terminal's resumable program, then becomes `argv`. `socket` names the daemon that
/// started the agent, so the revive asks that one.
pub(crate) fn launch(socket: Option<&str>, argv: &[String]) -> RpcError {
    report_revive(socket);
    exec(argv)
}

/// The params of `session.revive`: the terminal core named, and the agent's name when `KTRLR_AGENT` has one.
fn revive_params(terminal: &str, agent: Option<String>) -> serde_json::Value {
    let mut params = json!({"terminal": terminal});
    if let Some(agent) = agent.filter(|name| !name.is_empty()) {
        params["agent"] = json!(agent);
    }
    params
}

/// Asks the daemon at `paths` how to bring back the agent of this terminal, then launches it.
pub(crate) fn revive(paths: &Paths, socket: Option<&str>, caller: Option<String>) -> RpcError {
    let terminal = std::env::var("HC_TERMINAL_ID").unwrap_or_default();
    let started = Instant::now();
    let mut told = false;
    let reply = loop {
        // No launcher: a revive waits for the daemon that started the agent and never starts one of its own.
        let connected = ktrlr_client::connect_with(paths, None, crate::agent_hello(caller.clone())).map(|(client, _)| client);
        match connected.and_then(|mut client| client.call("session.revive", revive_params(&terminal, std::env::var("KTRLR_AGENT").ok()))) {
            Ok(reply) => break reply,
            Err(e) if e.kind() == ErrorKind::Unavailable && started.elapsed() < DAEMON_WAIT => {
                if !told {
                    eprintln!("ktrl: waiting for the ktrl daemon to bring the agent back: {}", e.message);
                    told = true;
                }
                std::thread::sleep(Duration::from_secs(2));
            }
            Err(e) => return e,
        }
    };
    let argv: Vec<String> = reply["argv"].as_array().into_iter().flatten().filter_map(|w| w.as_str().map(str::to_owned)).collect();
    if argv.is_empty() {
        return RpcError::new(ErrorKind::Internal, "session.revive answered no argv");
    }
    launch(socket, &argv)
}

fn report_revive(socket: Option<&str>) {
    let Some(token) = std::env::var(TOKEN).ok().filter(|t| !t.is_empty()) else { return };
    let Ok(ktrl) = std::env::current_exe() else { return };
    let mut argv = vec![ktrl.to_string_lossy().into_owned(), "hook".to_owned(), "agent-revive".to_owned()];
    argv.extend(socket.into_iter().flat_map(|socket| ["--socket".to_owned(), socket.to_owned()]));
    let time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let mut out = std::io::stdout();
    let _ = out.write_all(report(std::process::id(), time, &argv, &token).as_bytes());
    let _ = out.flush();
}

/// herdr-core's OSC 7577 report that `argv` resumes the program `pid`: base64 words, then a SHA-256 MAC of the body
/// keyed with the terminal's token. Core accepts it within 60 seconds of `time`.
fn report(pid: u32, time: u64, argv: &[String], token: &str) -> String {
    let words: Vec<String> = argv.iter().map(|word| base64::engine::general_purpose::STANDARD.encode(word)).collect();
    let body = format!("pid={pid}:time={time}:argv={}", words.join(","));
    format!("\x1b]7577;{body}:mac={}\x07", mac(&body, token))
}

fn mac(body: &str, token: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(body.as_bytes());
    hash.update(b":");
    hash.update(token.as_bytes());
    format!("{:x}", hash.finalize())
}

/// Replaces this process with `argv`, keeping its pid: the reported program is the agent from here on.
#[cfg(unix)]
fn exec(argv: &[String]) -> RpcError {
    use std::os::unix::process::CommandExt;
    let Some((program, args)) = argv.split_first() else { return RpcError::new(ErrorKind::Invalid, "nothing to run") };
    let error = std::process::Command::new(program).args(args).exec();
    RpcError::new(ErrorKind::Unavailable, format!("cannot start {program}: {error}"))
}

/// The daemon starts no agent through this on Windows (`agent_sessions::revivable`).
#[cfg(not(unix))]
fn exec(_: &[String]) -> RpcError {
    RpcError::new(ErrorKind::Invalid, "agent terminals are brought back only on Unix")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_revive_names_the_agent_only_when_the_environment_does() {
        assert_eq!(revive_params("t7", None), json!({"terminal": "t7"}));
        assert_eq!(revive_params("t7", Some(String::new())), json!({"terminal": "t7"}));
        assert_eq!(revive_params("t7", Some("pi".into())), json!({"terminal": "t7", "agent": "pi"}));
    }

    /// herdr-core's own test vector (crates/herdr-core/src/resume/protocol.rs, v0.1.23): the same body and token must give
    /// the MAC core expects, or core drops every report.
    #[test]
    fn a_report_carries_the_mac_herdr_core_checks() {
        let body = "pid=74877:time=1795543200:argv=bnZpbQ==,LVM=,L2hvbWUvdXNlci8ubG9jYWwvc3RhdGUvbnZpbS9zZXNzaW9ucy84ZjJjMWQudmlt";
        assert_eq!(mac(body, "dummy-token-replace-me"), "9dbb99bfb856749a87563839d7ce9062818d78cf25909db93f309e0cd3b1909b");
        let argv = ["nvim", "-S", "/home/user/.local/state/nvim/sessions/8f2c1d.vim"].map(str::to_owned);
        let sent = report(74877, 1795543200, &argv, "dummy-token-replace-me");
        assert_eq!(sent, format!("\x1b]7577;{body}:mac=9dbb99bfb856749a87563839d7ce9062818d78cf25909db93f309e0cd3b1909b\x07"));
    }
}
