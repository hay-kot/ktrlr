//! The debug link of the poke build: two plain TCP connections to a localhost bridge (`examples/poke_bridge.rs`), one to
//! `ktrl daemon stdio` and one to `hc connect`. It has no auth, no reconnect and no events. The ssh `Hub` replaces it.

use crate::rpc::RpcClient;
use crate::terminal::{Terminal, TerminalListener};
use crate::transport::TcpTransport;
use core_client::{ConnectOptions, Core};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum PokeError {
    #[error("{message}")]
    Failed { message: String },
}

impl PokeError {
    fn new(error: impl std::fmt::Display) -> PokeError {
        PokeError::Failed { message: error.to_string() }
    }
}

#[derive(uniffi::Record)]
pub struct PokeTerminal {
    pub address: String,
    pub name: String,
    pub role: String,
    pub status: String,
}

#[derive(uniffi::Record)]
pub struct PokeSession {
    pub name: String,
    /// The repository as owner/repo, else the chat workspace, else empty.
    pub group: String,
    pub status: String,
    pub machine: String,
    pub terminals: Vec<PokeTerminal>,
}

#[derive(uniffi::Object)]
pub struct PokeHub {
    daemon: RpcClient,
    core: Arc<Core>,
}

#[uniffi::export(async_runtime = "tokio")]
impl PokeHub {
    /// Says hello to the daemon at `daemon_addr` and the core at `core_addr` (both host:port).
    #[uniffi::constructor]
    pub async fn connect(daemon_addr: String, core_addr: String) -> Result<Arc<PokeHub>, PokeError> {
        let (daemon, _notices) = RpcClient::connect(TcpTransport::new(daemon_addr)).await.map_err(PokeError::new)?;
        daemon.hello().await.map_err(PokeError::new)?;
        let core = tokio::task::spawn_blocking(move || {
            let stream = std::net::TcpStream::connect(&core_addr)?;
            let writer = stream.try_clone()?;
            Core::connect_stream(stream, writer, ConnectOptions { hello_timeout: Some(Duration::from_secs(15)) })
        })
        .await
        .map_err(PokeError::new)?
        .map_err(PokeError::new)?;
        Ok(Arc::new(PokeHub { daemon, core }))
    }

    pub async fn sessions(&self) -> Result<Vec<PokeSession>, PokeError> {
        let reply = self.daemon.call("session.list", json!({})).await.map_err(PokeError::new)?;
        Ok(sessions_from(&reply))
    }

    /// Live terminals that no session owns.
    pub async fn terminals(&self) -> Result<Vec<PokeTerminal>, PokeError> {
        let (sessions, terminals) = tokio::try_join!(self.daemon.call("session.list", json!({})), self.daemon.call("terminal.list", json!({}))).map_err(PokeError::new)?;
        Ok(loose_terminals(&sessions, &terminals))
    }

    pub async fn open_terminal(&self, address: String, cols: u16, rows: u16, listener: Arc<dyn TerminalListener>) -> Result<Arc<Terminal>, PokeError> {
        let core = self.core.clone();
        let terminal = tokio::task::spawn_blocking(move || Terminal::open(core, &address, cols, rows, listener)).await.map_err(PokeError::new)?.map_err(PokeError::new)?;
        Ok(Arc::new(terminal))
    }
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_owned()
}

fn session_terminal(terminal: &Value) -> PokeTerminal {
    PokeTerminal { address: text(terminal, "address"), name: text(terminal, "name"), role: text(terminal, "role"), status: terminal["status"].as_str().unwrap_or("idle").to_owned() }
}

fn sessions_from(reply: &Value) -> Vec<PokeSession> {
    let sessions = reply["sessions"].as_array().map(Vec::as_slice).unwrap_or_default();
    sessions
        .iter()
        .map(|session| {
            let repo = text(session, "repo");
            let group = if repo.is_empty() { session["workspace"].as_str().unwrap_or_default().to_owned() } else { repo };
            PokeSession {
                name: text(session, "name"),
                group,
                status: session["status"].as_str().unwrap_or("idle").to_owned(),
                machine: text(session, "machine"),
                terminals: session["terminals"].as_array().map(Vec::as_slice).unwrap_or_default().iter().map(session_terminal).collect(),
            }
        })
        .collect()
}

/// The daemon lists no names for loose terminals, so the row shows the command: the program and, after an interpreter, its script.
fn command_name(terminal: &Value) -> String {
    let base = |arg: &Value| arg.as_str().map(|a| a.rsplit('/').next().unwrap_or(a).to_owned());
    match (base(&terminal["argv"][0]), base(&terminal["argv"][1])) {
        (Some(program), Some(script)) if !script.starts_with('-') => format!("{program} {script}"),
        (Some(program), _) => program,
        _ => terminal["address"].as_str().unwrap_or_default().to_owned(),
    }
}

fn loose_terminals(sessions: &Value, terminals: &Value) -> Vec<PokeTerminal> {
    let owned: HashSet<&str> = sessions["sessions"].as_array().into_iter().flatten().flat_map(|s| s["terminals"].as_array().into_iter().flatten()).filter_map(|t| t["address"].as_str()).collect();
    terminals["terminals"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["address"].as_str().is_some_and(|address| !owned.contains(address)))
        .map(|t| PokeTerminal {
            address: text(t, "address"),
            name: command_name(t),
            role: String::new(),
            status: t["report"]["status"].as_str().unwrap_or(t["state"].as_str().unwrap_or("idle")).to_owned(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_group_by_repo_then_workspace_and_list_their_terminals() {
        let reply = json!({"sessions": [
            {"name": "api work", "repo": "acme/api", "status": "blocked", "machine": "local", "terminals": [{"address": "t1", "name": "claude", "role": "agent", "status": "blocked"}, {"address": "t2", "name": "shell", "role": "shell", "status": null}]},
            {"name": "notes", "repo": "", "workspace": "scratch", "status": null, "machine": "box", "terminals": []}
        ]});
        let sessions = sessions_from(&reply);
        assert_eq!((sessions[0].group.as_str(), sessions[0].status.as_str(), sessions[0].terminals.len()), ("acme/api", "blocked", 2));
        assert_eq!(sessions[0].terminals[1].status, "idle");
        assert_eq!((sessions[1].group.as_str(), sessions[1].machine.as_str()), ("scratch", "box"));
    }

    #[test]
    fn loose_terminals_leave_out_the_ones_a_session_owns() {
        let sessions = json!({"sessions": [{"terminals": [{"address": "t1"}]}]});
        let terminals = json!({"terminals": [{"address": "t1", "argv": ["claude"]}, {"address": "t9", "argv": ["/bin/bash", "/tmp/build.sh"], "state": "running"}]});
        let loose = loose_terminals(&sessions, &terminals);
        assert_eq!(loose.len(), 1);
        assert_eq!((loose[0].address.as_str(), loose[0].name.as_str(), loose[0].status.as_str()), ("t9", "bash build.sh", "running"));
    }
}
