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
        let mut child = spawn::spawn(s.command(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())).unwrap();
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
        McpSession { child, stdin, lines }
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
    let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    names.sort();
    let mut tasks_ops: Vec<String> = ktrlr_ops::Catalog::all().iter().filter(|op| op.spec.toolset == "tasks").map(|op| op.spec.name.replace('.', "_")).collect();
    tasks_ops.extend(["op_call".to_owned(), "op_search".to_owned()]);
    tasks_ops.sort();
    assert!(tasks_ops.contains(&"task_create".to_owned()), "{tasks_ops:?}");
    assert_eq!(names, tasks_ops, "--tools tasks lists every op of the tasks toolset");
    assert!(tools.iter().all(|t| t["inputSchema"].is_object()));
    assert!(!s.dir.path().join("s.sock").exists(), "listing tools does not start the daemon");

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

    let missing = mcp.request(4, "tools/call", json!({"name": "task_show", "arguments": {"id": "t-nope"}}));
    assert!(missing.get("error").is_none(), "{missing}");
    assert_eq!(missing["result"]["isError"], json!(true));
    let text = missing["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.starts_with("not_found:"), "{text}");

    let listed = s.json(&["task", "list", "--status", "all"]).to_string();
    assert!(listed.contains(id), "{listed}");

    let shown = mcp.request(5, "tools/call", json!({"name": "task_show", "arguments": {"id": id}}));
    let called = mcp.request(6, "tools/call", json!({"name": "op_call", "arguments": {"op": "task.show", "input": {"id": id}}}));
    assert_eq!(called["result"], shown["result"], "op_call answers as the listed tool does");

    let outside = mcp.request(7, "tools/call", json!({"name": "op_call", "arguments": {"op": "memory_list", "input": {}}}));
    assert_eq!(outside["result"]["isError"], json!(false), "op_call reaches ops --tools left out: {outside}");
    let missing = mcp.request(8, "tools/call", json!({"name": "op_call", "arguments": {"op": "task.show", "input": {"id": "t-nope"}}}));
    assert_eq!(missing["result"]["isError"], json!(true), "a daemon error is a tool error, as for a listed tool: {missing}");
}

fn listed_names(args: &[&str]) -> Vec<String> {
    let s = Scratch::new();
    let mut mcp = McpSession::spawn(&s, args);
    mcp.request(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    let listed = mcp.request(2, "tools/list", json!({}));
    listed["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_owned()).collect()
}

#[test]
fn ktrl_mcp_serves_the_default_set_unless_told_otherwise() {
    let default = listed_names(&["mcp"]);
    assert!(default.contains(&"ask_create".to_owned()) && default.contains(&"op_search".to_owned()), "{default:?}");
    assert!(!default.contains(&"memory_add".to_owned()), "{default:?}");
    let all = listed_names(&["mcp", "--tools", "all"]);
    assert_eq!(all.len(), ktrlr_ops::Catalog::all().iter().count() + 2, "{all:?}");
}

fn daemon(s: &Scratch) -> Child {
    let daemon = spawn::spawn(s.command(&["daemon", "run"]).stdout(Stdio::null()).stderr(Stdio::null())).unwrap();
    test_support::wait_for("the daemon to answer", || s.run(&["daemon", "status"]).status.success());
    daemon
}

fn stop(s: &Scratch, mut daemon: Child) {
    assert!(s.run(&["daemon", "stop"]).status.success());
    test_support::wait_for("the daemon to exit", || daemon.try_wait().unwrap().is_some());
}

#[test]
fn an_ask_over_mcp_goes_on_after_a_daemon_restart() {
    let s = Scratch::new();
    let first = daemon(&s);
    let mut mcp = McpSession::spawn(&s, &["mcp"]);
    mcp.request(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    let tool = |name: &str, arguments: Value| json!({"name": name, "arguments": arguments});
    let ask = json!({"question": "Ship it?", "options": [{"label": "Yes"}, {"label": "No"}]});
    let mut later = ask.clone();
    later["wait"] = json!(0);
    let made = mcp.request(2, "tools/call", tool("ask_create", later));
    let id = made["result"]["structuredContent"]["id"].as_str().unwrap().to_owned();
    assert_eq!(made["result"]["structuredContent"]["status"], "pending", "{made}");
    assert_eq!(made["result"]["structuredContent"]["nonblocking"], true, "wait 0 goes on without the answer: {made}");
    let misspelled = mcp.request(20, "tools/call", tool("ask_create", json!({"question": "Go?", "wat": 0})));
    assert!(misspelled.to_string().contains("`wat`"), "{misspelled}");

    stop(&s, first);
    let second = daemon(&s);
    s.json(&["ask", "answer", &id, "Yes"]);
    let read = mcp.request(3, "tools/call", tool("ask_wait", json!({"id": id, "wait": 0})));
    assert_eq!(read["result"]["structuredContent"]["status"], "answered", "the first read after the restart: {read}");

    mcp.send(json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": tool("ask_create", ask)}));
    test_support::wait_for("the second question to be open", || s.json(&["ask", "list"])["asks"].as_array().is_some_and(|asks| asks.len() == 1));
    let open = s.json(&["ask", "list"])["asks"][0].clone();
    assert!(open.get("nonblocking").is_none(), "the tool waits, though it asks the daemon with wait 0: {open}");
    let id = open["id"].as_str().unwrap().to_owned();
    stop(&s, second);
    let third = daemon(&s);
    s.json(&["ask", "answer", &id, "No"]);
    let waited = mcp.read();
    assert_eq!((waited["id"].as_u64(), waited["result"]["structuredContent"]["answers"][0]["picked"][0].as_str()), (Some(4), Some("No")), "{waited}");
    stop(&s, third);
}

/// A git checkout with one commit, for a seeded session the review tools can read.
fn one_commit_checkout(s: &Scratch) -> String {
    let dir = common::canonical(&s.dir.path()).join("checkout");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    for args in [&["init", "-q", "-b", "main"][..], &["add", "."], &["commit", "-qm", "base"]] {
        test_support::git(&dir, args);
    }
    dir.to_string_lossy().into_owned()
}

#[test]
fn a_person_drafts_and_sends_a_review_through_the_review_tools() {
    let s = Scratch::new();
    let checkout = one_commit_checkout(&s);
    s.seed_session("s-mcp00001", "reviewed", &checkout, sessions::State::Active);
    let mut mcp = McpSession::spawn(&s, &["mcp", "--tools", "reviews"]);
    mcp.request(1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    mcp.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

    let listed = mcp.request(2, "tools/list", json!({}));
    let names: Vec<&str> = listed["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    for tool in ["review_comment", "review_uncomment", "review_send"] {
        assert!(names.contains(&tool), "{names:?}");
    }

    let call = |mcp: &mut McpSession, id: u64, name: &str, arguments: Value| mcp.request(id, "tools/call", json!({"name": name, "arguments": arguments}))["result"].clone();
    let drafted = call(&mut mcp, 3, "review_comment", json!({"session": "s-mcp00001", "kind": "review", "text": "split this up"}));
    assert_eq!(drafted["isError"], json!(false), "{drafted}");
    let comment = drafted["structuredContent"]["draft"]["comments"][0]["id"].as_str().unwrap().to_owned();
    assert!(comment.starts_with("local/rc-"), "{drafted}");

    let unsent = call(&mut mcp, 4, "review_send", json!({"session": "s-mcp00001"}));
    assert_eq!(unsent["isError"], json!(true), "the seeded session has no agent terminal: {unsent}");
    assert!(unsent["content"][0]["text"].as_str().unwrap().starts_with("not_found:"), "{unsent}");

    let removed = call(&mut mcp, 5, "review_uncomment", json!({"session": "s-mcp00001", "comment": comment}));
    assert_eq!((removed["isError"].clone(), removed["structuredContent"]["draft"].clone()), (json!(false), Value::Null), "{removed}");
}
