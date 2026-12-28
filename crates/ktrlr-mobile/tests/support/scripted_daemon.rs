//! A daemon that answers the reads of a first snapshot with fixed replies, served on the `ktrl daemon stdio` channel.

use super::ssh_server::{Exec, ExecResult};
use ktrlr_mobile::ssh::REMOTE_DAEMON_COMMAND;
use ktrlr_proto::reply;
use serde_json::Value;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// The daemon's replies to the reads of a first snapshot, by method.
pub fn answer(method: &str) -> Value {
    match method {
        "hello" => json!({"generation": ktrlr_proto::GENERATION, "version": "9.9.9", "methods": [], "features": []}),
        "events.subscribe" => json!({"seq": 1, "snapshot": {"machine": "local"}}),
        "session.list" => json!({"sessions": [{"id": "local/s-1", "name": "api work", "machine": "local", "kind": "code", "state": "active", "status": "working", "repo": "acme/api",
            "tags": [], "updated_at": "2026-12-11T09:41:00Z", "terminals": []}], "machines": [{"name": "local", "state": "connected"}]}),
        "machine.list" => json!({"machines": [{"name": "local", "link": "connected"}]}),
        "terminal.list" => json!({"terminals": []}),
        "daemon.paths" => json!({"machine": "local", "version": "9.9.9", "home": "/var/tmp", "groups": []}),
        "workspace.list" => json!({"workspaces": []}),
        "ask.list" => json!({"asks": []}),
        "notification.list" => json!({"notifications": []}),
        "inbox.list" => json!({"inboxes": [], "folders": [], "machines": []}),
        other => panic!("unexpected call {other}"),
    }
}

pub struct ScriptedDaemon;

impl Exec for ScriptedDaemon {
    fn exec(&self, command: &str) -> ExecResult {
        assert_eq!(command, REMOTE_DAEMON_COMMAND, "the phone runs the one command the plan names");
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let (read, mut write) = tokio::io::split(theirs);
        tokio::spawn(async move {
            let mut lines = BufReader::new(read).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let request: Value = serde_json::from_str(&line).unwrap();
                let result = answer(request["method"].as_str().unwrap());
                let mut out = serde_json::to_vec(&reply(request["id"].clone(), Ok(result))).unwrap();
                out.push(b'\n');
                if write.write_all(&out).await.is_err() {
                    return;
                }
            }
        });
        let (read, write) = tokio::io::split(ours);
        ExecResult::Run(Box::new(read), Box::new(write))
    }
}
