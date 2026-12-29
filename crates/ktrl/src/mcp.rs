//! `ktrl mcp`: an MCP server on stdio that proxies tool calls to the daemon.

use std::io::{BufRead, Write};
use std::time::{Duration, Instant};

use ktrlr_client::Client;
use ktrlr_ops::{Catalog, mcp};
use ktrlr_proto::{ErrorKind, Message, Paths, RpcError, read_line, reply, write_line};
use serde_json::{Value, json};

const SUPPORTED_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
const LATEST_VERSION: &str = "2025-06-18";

// Every agent reads this on every turn: `the_instructions_fit` keeps it under 1 KB.
const INSTRUCTIONS: &str = "ktrl drives ktrlr: tasks, coding sessions, Drive, memories, reviews and more. \
The default tools cover tasks (task_*), sessions (session_list for status, session_read, session_send with wait, session_wait), memory_recall and drive_show. \
For anything else, op_search with what you want to do, then op_call with the op and its input. \
Ids: tasks t-, comments tc-, sessions s-; another machine's id starts with its name (box/t-1a2b). \
To have the person choose before you go on, call ask_create with every question you have in one call (questions, each with 2 to 8 options); ask_wait keeps waiting while it is pending. \
ktrlr draws ktrlr-chart, mermaid, ktrlr-tree, ktrlr-calls and ktrlr-forge fences in replies and Markdown; the ktrlr-render skill has the keys.";

struct Server {
    catalog: Catalog,
    // op_search and op_call reach every op, not only the ones listed.
    all: Catalog,
    paths: Paths,
    caller: Option<String>,
    // Opened on the first tool call so `initialize` and `tools/list` work without a daemon.
    client: Option<Client>,
    version: String,
}

/// Serves JSON-RPC lines from `input` until end of input. Only protocol lines go to `output`.
pub fn serve(catalog: Catalog, paths: Paths, caller: Option<String>, mut input: impl BufRead, mut output: impl Write) -> anyhow::Result<()> {
    let mut server = Server { catalog, all: Catalog::all(), paths, caller, client: None, version: LATEST_VERSION.to_string() };
    let mut line = Vec::new();
    while read_line(&mut input, &mut line)? {
        let parsed =
            std::str::from_utf8(&line).map_err(|e| RpcError::new(ErrorKind::ParseError, e.to_string())).and_then(|text| if text.trim().is_empty() { Ok(None) } else { Message::parse(text).map(Some) });
        let response = match parsed {
            Ok(None) | Ok(Some(Message::Notification { .. } | Message::Response { .. })) => None,
            Ok(Some(Message::Request { id, method, params })) => Some(reply(id, server.handle(&method, params))),
            Err(e) => Some(reply(Value::Null, Err(e))),
        };
        if let Some(response) = response {
            write_line(&mut output, &response)?;
        }
    }
    Ok(())
}

impl Server {
    fn handle(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
        match method {
            "initialize" => Ok(self.initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => {
                let mut tools = mcp::tools(&self.catalog, &self.version);
                tools.extend(mcp::meta_tools(&self.version));
                Ok(json!({ "tools": tools }))
            }
            "tools/call" => self.call_tool(&params),
            other => Err(RpcError::new(ErrorKind::UnknownMethod, format!("unknown method {other}"))),
        }
    }

    fn initialize(&mut self, params: &Value) -> Value {
        self.version = params.get("protocolVersion").and_then(Value::as_str).filter(|v| SUPPORTED_VERSIONS.contains(v)).unwrap_or(LATEST_VERSION).to_string();
        json!({
            "protocolVersion": self.version,
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": { "name": "ktrl", "version": env!("CARGO_PKG_VERSION") },
            "instructions": INSTRUCTIONS,
        })
    }

    fn call_tool(&mut self, params: &Value) -> Result<Value, RpcError> {
        let name = params.get("name").and_then(Value::as_str).unwrap_or("");
        let arguments = match params.get("arguments") {
            None | Some(Value::Null) => json!({}),
            Some(arguments) => arguments.clone(),
        };
        match name {
            mcp::OP_SEARCH => self.op_search(&arguments).map(|result| self.success(result)),
            mcp::OP_CALL => {
                let op = arguments.get("op").and_then(Value::as_str).unwrap_or("");
                let found = mcp::find_op(&self.all, op).ok_or_else(|| {
                    let nearest = mcp::nearest_ops(&self.all, op).join(", ");
                    RpcError::new(ErrorKind::InvalidParams, format!("unknown op {op:?}; nearest: {nearest}. Find one with op_search."))
                })?;
                let input = match arguments.get("input") {
                    None | Some(Value::Null) => json!({}),
                    Some(input) => input.clone(),
                };
                Ok(self.call_op(found.spec.name, input))
            }
            _ => {
                // An unknown tool is a protocol error per the MCP spec; daemon errors are not.
                let op = mcp::tool_op(&self.catalog, name).ok_or_else(|| RpcError::new(ErrorKind::InvalidParams, format!("unknown tool {name}")))?;
                Ok(self.call_op(op.spec.name, arguments))
            }
        }
    }

    fn op_search(&self, arguments: &Value) -> Result<Value, RpcError> {
        let bad = |e: RpcError| RpcError::new(ErrorKind::InvalidParams, e.message);
        let query = arguments.get("query").and_then(Value::as_str).unwrap_or("");
        let toolset = arguments.get("toolset").and_then(Value::as_str).filter(|t| !t.is_empty());
        let limit = arguments.get("limit").and_then(Value::as_u64).map(|n| n as usize);
        let hits = mcp::search(&self.all, query, toolset, limit).map_err(bad)?;
        Ok(json!({ "ops": hits.into_iter().map(mcp::search_hit).collect::<Vec<_>>() }))
    }

    fn success(&self, result: Value) -> Value {
        let mut content = json!({
            "content": [{ "type": "text", "text": result.to_string() }],
            "isError": false,
        });
        if self.version == LATEST_VERSION {
            content["structuredContent"] = result;
        }
        content
    }

    /// A listed tool and `op_call` both land here, so they answer alike.
    fn call_op(&mut self, method: &str, mut arguments: Value) -> Value {
        crate::with_asking_terminal(method, &mut arguments, std::env::var("HC_TERMINAL_ID").ok());
        let result = if crate::waits_on_an_ask(method, &arguments) { self.call_ask(method, arguments) } else { self.call_daemon(method, arguments) };
        match result {
            Ok(result) => self.success(result),
            Err(e) => {
                let mut text = format!("{}: {}", e.kind().as_str(), e.message);
                if let Some(detail) = &e.data.detail {
                    text.push_str(&format!("\ndetail: {detail}"));
                }
                json!({ "content": [{ "type": "text", "text": text }], "isError": true })
            }
        }
    }

    /// `ask.create` and `ask.wait` with the wait done here, so that a daemon restart under it does not lose the ask. The reply
    /// still says pending after the wait, as the agent's tool timeout needs.
    fn call_ask(&mut self, method: &str, mut arguments: Value) -> Result<Value, RpcError> {
        let wait = arguments["wait"].as_f64().unwrap_or(ktrlr_proto::ASK_WAIT_DEFAULT_S);
        let asked = Instant::now();
        let waited = if method == "ask.create" {
            arguments["wait"] = json!(wait.min(crate::AT_ONCE));
            let made = self.call_daemon(method, arguments)?;
            if made["status"] != "pending" || wait == 0.0 {
                return Ok(made);
            }
            crate::AskWaited { id: made["id"].clone(), last: Some(made) }
        } else {
            if self.client.is_none() {
                self.client = Some(crate::connect(&self.paths, self.caller.clone())?);
            }
            crate::AskWaited { id: arguments["id"].clone(), last: None }
        };
        crate::wait_on_ask(&mut self.client, &self.paths, self.caller.clone(), waited, Some(asked + Duration::from_secs_f64(wait)))
    }

    /// A broken connection (daemon replaced or stopped between calls) shows up
    /// as `unavailable`. One reconnect covers it and auto-starts the daemon.
    fn call_daemon(&mut self, method: &str, arguments: Value) -> Result<Value, RpcError> {
        match self.try_call(method, arguments.clone()) {
            Err(e) if e.kind() == ErrorKind::Unavailable => {
                // The daemon may still do a call that ran out of time: sent again, a write happens twice.
                if self.client.take().is_some_and(|client| client.timed_out()) {
                    return Err(e);
                }
                self.try_call(method, arguments)
            }
            other => other,
        }
    }

    fn try_call(&mut self, method: &str, arguments: Value) -> Result<Value, RpcError> {
        if self.client.is_none() {
            self.client = Some(crate::connect(&self.paths, self.caller.clone())?);
        }
        let client = self.client.as_mut().expect("connected above");
        client.call(method, arguments)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(catalog: Catalog, requests: &[Value]) -> Vec<Value> {
        let input: String = requests.iter().map(|r| format!("{r}\n")).collect();
        let mut output = Vec::new();
        serve(catalog, Paths::under(std::path::Path::new("/nonexistent/ktrl-mcp-test")), None, input.as_bytes(), &mut output).unwrap();
        String::from_utf8(output).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    fn request(id: u64, method: &str, params: Value) -> Value {
        ktrlr_proto::request(json!(id), method, params)
    }

    fn initialize(version: &str) -> Value {
        request(1, "initialize", json!({ "protocolVersion": version }))
    }

    fn tasks() -> Catalog {
        Catalog::all().select(&["tasks".to_string()]).unwrap()
    }

    /// The tool names of every op that declares the `tasks` toolset, so a new tasks op needs no count bumped here, and the meta tools.
    fn tasks_tool_names() -> Vec<String> {
        let mut names: Vec<String> = Catalog::all().iter().filter(|op| op.spec.toolset == "tasks").map(|op| op.spec.name.replace('.', "_")).collect();
        names.extend([mcp::OP_SEARCH.to_owned(), mcp::OP_CALL.to_owned()]);
        names.sort();
        names
    }

    fn names_of(tools: &[Value]) -> Vec<String> {
        let mut names: Vec<String> = tools.iter().map(|t| t["name"].as_str().unwrap().to_owned()).collect();
        names.sort();
        names
    }

    #[test]
    fn initialize_echoes_supported_versions() {
        for version in SUPPORTED_VERSIONS {
            let replies = run(tasks(), &[initialize(version)]);
            let result = &replies[0]["result"];
            assert_eq!(result["protocolVersion"], json!(version));
            assert_eq!(result["capabilities"]["tools"]["listChanged"], json!(false));
            assert_eq!(result["serverInfo"]["name"], json!("ktrl"));
            assert!(result["instructions"].is_string());
        }
    }

    #[test]
    fn initialize_falls_back_to_the_latest_version() {
        let replies = run(tasks(), &[initialize("1999-01-01")]);
        assert_eq!(replies[0]["result"]["protocolVersion"], json!("2025-06-18"));
    }

    #[test]
    fn tools_list_has_schemas_for_the_negotiated_version() {
        assert!(tasks_tool_names().contains(&"task_create".to_owned()), "the tasks toolset has its ops: {:?}", tasks_tool_names());
        let replies = run(tasks(), &[initialize("2025-06-18"), request(2, "tools/list", json!({}))]);
        let tools = replies[1]["result"]["tools"].as_array().unwrap();
        assert_eq!(names_of(tools), tasks_tool_names());
        for tool in tools {
            assert!(tool["inputSchema"].is_object(), "{tool}");
            assert!(tool.get("outputSchema").is_none(), "{tool}");
            assert!(tool["title"].is_string(), "{tool}");
        }

        let replies = run(tasks(), &[initialize("2024-11-05"), request(2, "tools/list", json!({}))]);
        let tools = replies[1]["result"]["tools"].as_array().unwrap();
        assert_eq!(names_of(tools), tasks_tool_names());
        for tool in tools {
            assert!(tool["inputSchema"].is_object(), "{tool}");
            assert!(tool.get("outputSchema").is_none(), "{tool}");
            assert!(tool.get("title").is_none(), "{tool}");
        }
    }

    fn tools_list_bytes(catalog: Catalog) -> usize {
        let replies = run(catalog, &[initialize(LATEST_VERSION), request(2, "tools/list", json!({}))]);
        replies[1]["result"].to_string().len()
    }

    /// No tokenizer runs in tests, so the budget is bytes of `tools/list` JSON. The
    /// full list was 352 KB without output schemas and 1.24 MB with them, so this
    /// fails if they come back while leaving room for new ops.
    #[test]
    fn the_full_tool_list_stays_within_its_byte_budget() {
        const BUDGET: usize = 512 * 1024;
        let bytes = tools_list_bytes(Catalog::all());
        assert!(bytes <= BUDGET, "tools/list for every op is {bytes} bytes, over the {BUDGET} budget");
    }

    fn call(name: &str, arguments: Value) -> Value {
        let replies = run(tasks(), &[initialize(LATEST_VERSION), request(2, "tools/call", json!({"name": name, "arguments": arguments}))]);
        replies[1].clone()
    }

    #[test]
    fn op_search_reaches_ops_outside_the_selected_toolsets() {
        let reply = call("op_search", json!({"query": "remember a lesson"}));
        let result = &reply["result"];
        assert_eq!(result["isError"], json!(false), "{reply}");
        let first = &result["structuredContent"]["ops"][0];
        assert_eq!(first["op"], json!("memory.add"), "{reply}");
        assert_eq!(first["toolset"], json!("memories"));
        assert!(first["input_schema"]["properties"].is_object(), "{first}");
        let text: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(text, result["structuredContent"]);
    }

    #[test]
    fn op_search_rejects_an_empty_query_and_an_unknown_toolset() {
        for arguments in [json!({}), json!({"query": "  "}), json!({"query": "add", "toolset": "nope"})] {
            let reply = call("op_search", arguments.clone());
            assert_eq!(reply["error"]["code"], json!(-32602), "{arguments}: {reply}");
        }
    }

    #[test]
    fn op_call_names_the_nearest_ops_for_an_unknown_one() {
        let reply = call("op_call", json!({"op": "memory.ad", "input": {}}));
        assert_eq!(reply["error"]["code"], json!(-32602), "{reply}");
        let message = reply["error"]["message"].as_str().unwrap();
        assert!(message.contains("memory.add") && message.contains("op_search"), "{message}");
    }

    fn listed(names: &[&str]) -> (Vec<Value>, usize) {
        let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
        let replies = run(Catalog::all().select(&names).unwrap(), &[initialize(LATEST_VERSION), request(2, "tools/list", json!({}))]);
        let bytes = replies[1]["result"].to_string().len();
        (replies[1]["result"]["tools"].as_array().unwrap().clone(), bytes)
    }

    /// Every listed tool costs every agent context on every turn. A tool that would push the default list over
    /// this belongs behind op_search, or its description needs cutting.
    #[test]
    fn the_default_tool_list_stays_small() {
        const MAX_TOOLS: usize = 20;
        const BUDGET: usize = 32 * 1024;
        let (tools, bytes) = listed(&["default"]);
        assert!(tools.len() <= MAX_TOOLS, "the default list has {} tools, over {MAX_TOOLS}", tools.len());
        assert!(bytes <= BUDGET, "the default tools/list is {bytes} bytes, over the {BUDGET} budget");
        let mut wanted: Vec<String> = mcp::DEFAULT_OPS.iter().map(|op| op.replace('.', "_")).collect();
        wanted.extend([mcp::OP_SEARCH.to_owned(), mcp::OP_CALL.to_owned()]);
        wanted.sort();
        assert_eq!(names_of(&tools), wanted);
        for person_side in ["ask_answer", "ask_reply", "ask_cancel", "ask_list"] {
            assert!(!wanted.contains(&person_side.to_owned()), "{person_side} is the person's, not a session agent's");
        }
    }

    #[test]
    fn ask_tools_load_always() {
        let (tools, _) = listed(&["default"]);
        let always: Vec<String> = names_of(&tools.iter().filter(|t| t["_meta"]["anthropic/alwaysLoad"] == json!(true)).cloned().collect::<Vec<_>>());
        assert_eq!(always, ["ask_create", "ask_wait", "op_search"]);
    }

    #[test]
    fn tools_all_lists_every_op() {
        let (tools, _) = listed(&["all"]);
        assert_eq!(tools.len(), Catalog::all().iter().count() + 2);
        let (mixed, _) = listed(&["default", "memories"]);
        let names = names_of(&mixed);
        assert!(names.contains(&"ask_create".to_owned()) && names.contains(&"memory_add".to_owned()), "{names:?}");
    }

    #[test]
    fn the_instructions_fit() {
        assert!(INSTRUCTIONS.len() < 1024, "{} bytes", INSTRUCTIONS.len());
        for tool in ["op_search", "op_call", "ask_create"] {
            assert!(INSTRUCTIONS.contains(tool), "{tool}");
        }
    }

    #[test]
    fn ping_answers_an_empty_object() {
        let replies = run(tasks(), &[request(7, "ping", json!({}))]);
        assert_eq!(replies[0]["id"], json!(7));
        assert_eq!(replies[0]["result"], json!({}));
    }

    #[test]
    fn unknown_methods_get_a_method_error() {
        let replies = run(tasks(), &[request(3, "resources/list", json!({}))]);
        assert_eq!(replies[0]["id"], json!(3));
        assert_eq!(replies[0]["error"]["code"], json!(-32601));
    }

    #[test]
    fn notifications_get_no_reply() {
        let replies = run(tasks(), &[ktrlr_proto::notification("notifications/initialized", json!({})), ktrlr_proto::notification("notifications/whatever", json!({})), request(4, "ping", json!({}))]);
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0]["id"], json!(4));
    }

    #[test]
    fn unknown_tools_are_protocol_errors() {
        let replies = run(tasks(), &[request(5, "tools/call", json!({"name": "nope", "arguments": {}}))]);
        assert_eq!(replies[0]["error"]["code"], json!(-32602));
        assert_eq!(replies[0]["error"]["message"], json!("unknown tool nope"));
    }

    #[test]
    fn a_bad_line_gets_a_parse_error_and_the_server_keeps_going() {
        let mut output = Vec::new();
        let input = format!("not json\n{}\n", request(1, "ping", json!({})));
        serve(tasks(), Paths::under(std::path::Path::new("/nonexistent/ktrl-mcp-test")), None, input.as_bytes(), &mut output).unwrap();
        let lines: Vec<Value> = String::from_utf8(output).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines[0]["error"]["code"], json!(-32700));
        assert_eq!(lines[1]["result"], json!({}));
    }

    #[test]
    fn an_unknown_toolset_fails_selection() {
        let Err(err) = Catalog::all().select(&["nope".to_string()]) else {
            panic!("nope is not a toolset");
        };
        assert_eq!(err.kind(), ErrorKind::Invalid);
    }
}
