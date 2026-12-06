#![cfg(unix)]

mod common;

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Duration;

use common::Scratch;
use serde_json::{Value, json};

struct McpSession {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
}

impl McpSession {
    fn spawn(s: &Scratch, args: &[&str]) -> Self {
        let mut child = s
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        // A reader thread lets every read have a deadline.
        let (tx, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        McpSession {
            child,
            stdin,
            lines,
        }
    }

    fn send(&mut self, message: Value) {
        writeln!(self.stdin, "{message}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn read(&self) -> Value {
        match self.lines.recv_timeout(Duration::from_secs(60)) {
            Ok(line) => serde_json::from_str(&line).unwrap(),
            Err(RecvTimeoutError::Timeout) => panic!("no reply from ktrl mcp within 60 s"),
            Err(RecvTimeoutError::Disconnected) => panic!("ktrl mcp closed stdout"),
        }
    }

    fn request(&mut self, id: u64, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let reply = self.read();
        assert_eq!(reply["id"], json!(id), "{reply}");
        reply
    }
}

impl Drop for McpSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn tools_round_trip_through_the_daemon() {
    let s = Scratch::new();
    let mut mcp = McpSession::spawn(&s, &["mcp", "--tools", "tasks"]);

    let init = mcp.request(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    assert_eq!(init["result"]["protocolVersion"], json!("2025-06-18"));
    mcp.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

    let listed = mcp.request(2, "tools/list", json!({}));
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 10);
    assert!(tools.iter().all(|t| t["inputSchema"].is_object()));
    assert!(
        !s.dir.path().join("s.sock").exists(),
        "listing tools does not start the daemon"
    );

    let created = mcp.request(
        3,
        "tools/call",
        json!({"name": "task_create", "arguments": {
            "title": "x", "type": "epic", "props": {"acme.k": 1}
        }}),
    );
    let result = &created["result"];
    assert_eq!(result["isError"], json!(false), "{created}");
    let id = result["structuredContent"]["id"].as_str().unwrap();
    assert!(id.starts_with("local/t-"), "{id}");
    assert_eq!(result["structuredContent"]["props"]["acme.k"], json!(1));
    let text: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text, result["structuredContent"]);

    let missing = mcp.request(
        4,
        "tools/call",
        json!({"name": "task_show", "arguments": {"id": "t-nope"}}),
    );
    assert!(missing.get("error").is_none(), "{missing}");
    assert_eq!(missing["result"]["isError"], json!(true));
    let text = missing["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("not_found:"), "{text}");

    let listed = s.json(&["task", "list", "--status", "all"]).to_string();
    assert!(listed.contains(id), "{listed}");
}
