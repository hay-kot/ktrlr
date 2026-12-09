//! Agents that speak the Agent Client Protocol (ACP v1, agentclientprotocol.com) over stdio: one adapter for every
//! agent without a native one. An agent is a row of `PROGRAMS`; the fold speaks the protocol for all of them.
//!
//! The client advertises neither file system nor terminals, so the agent reads, writes and runs commands itself on its
//! own machine, as it does in its terminal. The fold reads the few v1 shapes it needs from the records and ignores
//! update kinds it does not know, as the spec requires.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::sync::Arc;

use ktrlr_proto::RpcError;
use serde_json::{Value, json};

use super::adapter::{self, AgentAdapter, Fold as FoldApi, MAX_OUTPUT, clip, settle};
use super::attachments::Attachments;
use super::store::TranscriptStore;
use super::{ModelNews, Settings, Signal, Slot, Transcript};
use crate::Inner;
use ktrlr_ops::agent::conversation::{Item, ItemKind, ToolCall, ToolKind, ToolStatus};

/// The protocol version the fold speaks.
const PROTOCOL_VERSION: u64 = 1;

/// One ACP agent program: how its CLI enters ACP mode and how its terminal resumes a conversation.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Program {
    /// The program's name, as a session's command starts and the views name it.
    pub(crate) name: &'static str,
    /// Words that put the CLI in ACP mode, put right after the program word (`gemini --acp`, `opencode acp`).
    pub(crate) acp_args: &'static [&'static str],
    /// The terminal's flag that resumes a conversation by id. None: the terminal starts a new one.
    pub(crate) resume_flag: Option<&'static str>,
}

/// The agents that get the conversation view through ACP. claude, codex and pi keep their native adapters: claude's
/// ACP bridge wraps the Agent SDK, not the CLI under the person's login, and the native ones show more.
pub(crate) const PROGRAMS: &[Program] = &[
    Program { name: "gemini", acp_args: &["--acp"], resume_flag: Some("--resume") },
    Program { name: "copilot", acp_args: &["--acp"], resume_flag: Some("--resume") },
    Program { name: "opencode", acp_args: &["acp"], resume_flag: Some("--session") },
];

pub(crate) fn named(program: &str) -> Option<&'static Program> {
    PROGRAMS.iter().find(|p| p.name == program)
}

impl Program {
    /// `line` without its resume flag and value: ktrlr picks the conversation itself.
    fn without_resume_flags(&self, line: &str) -> String {
        let (words, drop) = self.resume_words(line);
        super::cut_words(line, &words, &drop)
    }

    /// `command` in ACP mode: the ACP words right after the program word, the person's other flags kept.
    fn acp_line(&self, command: &str) -> String {
        let words = super::shell_word_ranges(command);
        let Some(first) = words.first() else { return command.to_owned() };
        format!("{} {}{}", &command[..first.end], self.acp_args.join(" "), &command[first.end..])
    }
}

impl AgentAdapter for Program {
    fn name(&self) -> &'static str {
        self.name
    }

    /// ACP's tool kinds, which the fold puts in the tool's name.
    fn tool_kind(&self, name: &str) -> Option<ToolKind> {
        Some(match name.to_ascii_lowercase().as_str() {
            "execute" => ToolKind::Shell,
            "read" => ToolKind::Read,
            "edit" | "delete" | "move" => ToolKind::Edit,
            "search" => ToolKind::Grep,
            "fetch" => ToolKind::Web,
            _ => return None,
        })
    }

    /// Models and effort go over the protocol, not the command line.
    fn with_choice(&self, line: &str, _model: Option<&str>, _effort: Option<&str>) -> String {
        line.to_owned()
    }

    fn command_choice(&self, _command: &str) -> (Option<String>, Option<String>) {
        (None, None)
    }

    fn valued_options(&self) -> &'static [&'static str] {
        &[]
    }

    /// The program's resume flag and its value.
    fn resume_words(&self, line: &str) -> (Vec<Range<usize>>, Vec<bool>) {
        let words = super::shell_word_ranges(line);
        let mut drop = vec![false; words.len()];
        let Some(flag) = self.resume_flag else { return (words, drop) };
        let mut i = 0;
        while i < words.len() {
            let word = &line[words[i].clone()];
            if word == "--" {
                break;
            }
            if word == flag {
                drop[i] = true;
                if words.get(i + 1).is_some_and(|w| !line[w.clone()].starts_with('-')) {
                    drop[i + 1] = true;
                    i += 1;
                }
            } else if word.strip_prefix(flag).is_some_and(|rest| rest.starts_with('=')) {
                drop[i] = true;
            }
            i += 1;
        }
        (words, drop)
    }

    fn terminal_line(&self, line: &str, id: &str) -> String {
        let line = self.without_resume_flags(line);
        match self.resume_flag {
            Some(flag) => format!("{line} {flag} {id}"),
            None => line,
        }
    }

    /// The agent picks the session id in its `session/new` answer.
    fn names_own_thread(&self) -> bool {
        true
    }

    /// An ACP agent keeps no transcript ktrlr reads; `session/load` replays it through the process.
    fn store(&self, _inner: &Inner) -> Option<Box<dyn TranscriptStore>> {
        None
    }

    fn read_history(&self, _inner: &Arc<Inner>, _slot: &Slot) -> Result<Transcript, String> {
        Ok(Transcript::default())
    }

    fn launch(&self, inner: &Arc<Inner>, slot: &Slot, settings: &Settings) -> Result<(String, Box<dyn FoldApi>), RpcError> {
        let (session, command) = (&slot.session, slot.command.as_str());
        let command = self.with_settings(&super::protocol_command(inner, session, command)?, settings, true);
        let command = self.without_resume_flags(&command);
        Ok((self.acp_line(&command), Box::new(Fold::new(self.name, session.agent_session_id.clone(), &session.path))))
    }
}

/// What a reply of ours answers.
enum Pending {
    Initialize,
    New,
    Load,
    Prompt,
}

/// One ACP agent process: the requests it owes answers to, its session and the text item its chunks grow.
pub(crate) struct Fold {
    agent: &'static str,
    next: u64,
    pending: HashMap<u64, Pending>,
    cwd: String,
    /// The session to load, until the agent answers.
    resume: Option<String>,
    session: Option<String>,
    /// Messages sent before the session exists, or while its history still replays.
    queued: Vec<(String, Attachments)>,
    loading: bool,
    /// Numbers the text items: v1 chunks carry no message id, so a run of chunks of one kind is one item.
    turn: u64,
    pieces: u64,
    open: Option<(ItemKind, String)>,
    /// The permission requests the agent waits on, by tool: an interrupt answers them `cancelled`.
    asking: HashMap<String, Value>,
    news: ModelNews,
}

impl Fold {
    pub(crate) fn new(agent: &'static str, resume: Option<String>, cwd: &str) -> Self {
        Fold {
            agent,
            next: 1,
            pending: HashMap::new(),
            cwd: cwd.to_owned(),
            resume,
            session: None,
            queued: Vec::new(),
            loading: false,
            turn: 0,
            pieces: 0,
            open: None,
            asking: HashMap::new(),
            news: ModelNews::default(),
        }
    }

    fn request(&mut self, method: &str, params: Value, pending: Pending) -> Value {
        let id = self.next;
        self.next += 1;
        self.pending.insert(id, pending);
        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
    }

    fn new_session(&mut self) -> Value {
        self.request("session/new", json!({ "cwd": self.cwd, "mcpServers": [] }), Pending::New)
    }

    fn prompt(&mut self, session: &str, text: &str, attachments: &Attachments) -> Value {
        self.turn += 1;
        self.open = None;
        let mut prompt = vec![json!({ "type": "text", "text": text })];
        for path in attachments.images.iter().chain(&attachments.files) {
            let name = std::path::Path::new(path).file_name().map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned());
            prompt.push(json!({ "type": "resource_link", "uri": format!("file://{path}"), "name": name }));
        }
        self.request("session/prompt", json!({ "sessionId": session, "prompt": prompt }), Pending::Prompt)
    }

    /// The session is open and its history in: the messages that waited for it go out.
    fn opened(&mut self, items: &mut Transcript, session: String) -> (Signal, Vec<Value>) {
        self.loading = false;
        self.open = None;
        for item in &mut items.items {
            settle(item);
        }
        self.session = Some(session.clone());
        let queued = std::mem::take(&mut self.queued);
        let sends = queued.iter().map(|(text, attachments)| self.prompt(&session, text, attachments)).collect();
        (Signal::SessionId(session), sends)
    }

    fn reply(&mut self, items: &mut Transcript, id: &Value, record: &Value) -> (Vec<String>, Signal, Vec<Value>) {
        let Some(pending) = id.as_u64().and_then(|id| self.pending.remove(&id)) else { return (Vec::new(), Signal::None, Vec::new()) };
        let result = &record["result"];
        let error = record.get("error").map(|e| e["message"].as_str().unwrap_or("the agent refused the request").to_owned());
        match (pending, error) {
            (Pending::Initialize, Some(error)) | (Pending::New, Some(error)) => (Vec::new(), Signal::TurnDone { error: Some(error) }, Vec::new()),
            (Pending::Initialize, None) => {
                let can_load = result["agentCapabilities"]["loadSession"] == true;
                match self.resume.clone() {
                    Some(session) if can_load => {
                        self.loading = true;
                        self.turn += 1;
                        let load = self.request("session/load", json!({ "sessionId": session, "cwd": self.cwd, "mcpServers": [] }), Pending::Load);
                        (Vec::new(), Signal::None, vec![load])
                    }
                    Some(_) => {
                        self.resume = None;
                        let note = self.note(items);
                        (vec![note], Signal::None, vec![self.new_session()])
                    }
                    None => (Vec::new(), Signal::None, vec![self.new_session()]),
                }
            }
            (Pending::New, None) => {
                let Some(session) = result["sessionId"].as_str().map(str::to_owned) else {
                    return (Vec::new(), Signal::TurnDone { error: Some("the agent answered session/new without a session id".into()) }, Vec::new());
                };
                let (signal, sends) = self.opened(items, session);
                (Vec::new(), signal, sends)
            }
            (Pending::Load, None) => {
                let session = self.resume.take().unwrap_or_default();
                let changed = items.items.iter().map(|i| i.id.clone()).collect();
                let (signal, sends) = self.opened(items, session);
                (changed, signal, sends)
            }
            // A session the agent no longer has: start a new one rather than leave the person with none.
            (Pending::Load, Some(_)) => {
                self.resume = None;
                self.loading = false;
                (Vec::new(), Signal::None, vec![self.new_session()])
            }
            (Pending::Prompt, error) => {
                self.open = None;
                self.asking.clear();
                let error = error.or_else(|| match result["stopReason"].as_str() {
                    Some("refusal") => Some(format!("{} refused to go on", self.agent)),
                    Some("max_tokens") => Some(format!("{} reached its token limit", self.agent)),
                    Some("max_turn_requests") => Some(format!("{} reached its limit of model requests for one turn", self.agent)),
                    _ => None,
                });
                (Vec::new(), Signal::TurnDone { error }, Vec::new())
            }
        }
    }

    /// The one line a resumed conversation shows when the agent cannot replay it.
    fn note(&mut self, items: &mut Transcript) -> String {
        let id = "acp-no-history".to_owned();
        let text = format!("{} cannot reload earlier turns, so they show only in its terminal.", self.agent);
        items.entry(&id, || Item { text, ..adapter::item(id.clone(), ItemKind::Notice) });
        id
    }

    fn server_request(&mut self, items: &mut Transcript, method: &str, id: &Value, params: &Value) -> (Vec<String>, Signal, Vec<Value>) {
        match method {
            "session/request_permission" => {
                let call = &params["toolCall"];
                let Some(tool) = call["toolCallId"].as_str().map(str::to_owned) else {
                    return (Vec::new(), Signal::None, vec![json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": { "outcome": "cancelled" } } })]);
                };
                put_tool(items, call);
                let request = id.to_string();
                if let Some(call) = items.get_mut(&tool).and_then(|i| i.tool.as_mut()) {
                    call.status = ToolStatus::Asking;
                    call.request = Some(request.clone());
                    // What the answer needs later: `held_for` takes it from the input.
                    call.input["acpOptions"] = params["options"].clone();
                }
                self.open = None;
                self.asking.insert(tool.clone(), id.clone());
                (vec![tool.clone()], Signal::Asking { request, tool }, Vec::new())
            }
            _ => (Vec::new(), Signal::None, vec![json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("ktrlr does not answer {method}") } })]),
        }
    }

    fn update(&mut self, items: &mut Transcript, update: &Value) -> Vec<String> {
        match update["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => self.grow(items, ItemKind::Assistant, &update["content"]),
            Some("agent_thought_chunk") => self.grow(items, ItemKind::Thinking, &update["content"]),
            Some("user_message_chunk") => self.grow(items, ItemKind::User, &update["content"]),
            Some("tool_call" | "tool_call_update") => {
                self.open = None;
                // The tool moved on, so its permission request has its answer.
                if update["status"].as_str().is_some_and(|s| s != "pending")
                    && let Some(tool) = update["toolCallId"].as_str()
                {
                    self.asking.remove(tool);
                }
                put_tool(items, update).into_iter().collect()
            }
            _ => Vec::new(),
        }
    }

    /// A chunk joins the open item of its kind, or starts the next one.
    fn grow(&mut self, items: &mut Transcript, kind: ItemKind, content: &Value) -> Vec<String> {
        let Some(text) = content["text"].as_str().filter(|_| content["type"] == "text") else { return Vec::new() };
        let id = match &self.open {
            Some((open, id)) if *open == kind => id.clone(),
            _ => {
                self.pieces += 1;
                let id = format!("acp-{}-{}", self.turn, self.pieces);
                self.open = Some((kind, id.clone()));
                id
            }
        };
        // A replayed history is finished; a live chunk streams until the turn ends.
        let streaming = !self.loading;
        let item = items.entry(&id, || Item { streaming, ..adapter::item(id.clone(), kind) });
        item.text.push_str(text);
        vec![id]
    }
}

/// Builds or updates the tool item of an ACP `tool_call`, `tool_call_update` or a permission's `toolCall`. The tool's
/// name is ACP's kind, which `tool_kind` groups; its title is the input's `description`, as claude's Bash has it.
fn put_tool(items: &mut Transcript, call: &Value) -> Option<String> {
    let id = call["toolCallId"].as_str()?.to_owned();
    let item = items.entry(&id, || Item { tool: Some(ToolCall { name: "other".into(), input: json!({}), ..ToolCall::default() }), ..adapter::item(id.clone(), ItemKind::Tool) });
    let tool = item.tool.get_or_insert_with(ToolCall::default);
    if let Some(kind) = call["kind"].as_str() {
        tool.name = kind.to_owned();
    }
    if let Some(raw) = call["rawInput"].as_object() {
        let input = tool.input.as_object_mut().map(std::mem::take).unwrap_or_default();
        tool.input = Value::Object(input.into_iter().chain(raw.clone()).collect());
    }
    if let Some(title) = call["title"].as_str() {
        tool.input["description"] = json!(title);
    }
    if let Some(content) = call["content"].as_array() {
        let mut text = Vec::new();
        for part in content {
            match part["type"].as_str() {
                Some("content") => text.extend(part["content"]["text"].as_str().map(str::to_owned)),
                // The edit view reads claude's Edit input, so a diff fills it.
                Some("diff") => {
                    tool.input["file_path"] = part["path"].clone();
                    tool.input["old_string"] = json!(part["oldText"].as_str().unwrap_or_default());
                    tool.input["new_string"] = part["newText"].clone();
                }
                _ => {}
            }
        }
        if !text.is_empty() {
            tool.output = clip(&text.join("\n"), MAX_OUTPUT);
        }
    }
    match call["status"].as_str() {
        Some("pending" | "in_progress") if tool.status != ToolStatus::Asking => tool.status = ToolStatus::Running,
        Some("completed") => tool.status = ToolStatus::Done,
        Some("failed") if tool.status != ToolStatus::Denied => tool.status = ToolStatus::Failed,
        _ => {}
    }
    if matches!(tool.status, ToolStatus::Done | ToolStatus::Failed) {
        tool.request = None;
    }
    Some(id)
}

impl FoldApi for Fold {
    fn start(&mut self) -> Vec<Value> {
        let version = env!("CARGO_PKG_VERSION");
        let params = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false },
            "clientInfo": { "name": "ktrlr", "version": version },
        });
        vec![self.request("initialize", params, Pending::Initialize)]
    }

    fn apply(&mut self, items: &mut Transcript, record: &Value) -> (Vec<String>, Signal, Vec<Value>) {
        match (record.get("method").and_then(Value::as_str), record.get("id")) {
            (Some(method), Some(id)) => self.server_request(items, method, id, &record["params"]),
            (Some("session/update"), None) => (self.update(items, &record["params"]["update"]), Signal::None, Vec::new()),
            (Some(_), None) => (Vec::new(), Signal::None, Vec::new()),
            (None, Some(id)) => self.reply(items, id, record),
            (None, None) => (Vec::new(), Signal::None, Vec::new()),
        }
    }

    fn send(&mut self, text: &str, attachments: &Attachments) -> Vec<Value> {
        match self.session.clone().filter(|_| !self.loading) {
            Some(session) => vec![self.prompt(&session, text, attachments)],
            None => {
                self.queued.push((text.to_owned(), attachments.clone()));
                Vec::new()
            }
        }
    }

    /// `session/cancel`, then `cancelled` for each permission request still open, as the spec asks of the client. The
    /// agent answers the prompt with `cancelled`.
    fn interrupt(&mut self) -> Vec<Value> {
        let Some(session) = self.session.clone() else { return Vec::new() };
        let cancel = json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": session } });
        let open = self.asking.drain().map(|(_, id)| json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": { "outcome": "cancelled" } } }));
        std::iter::once(cancel).chain(open).collect()
    }

    fn answer(&self, _request: &str, held: &Value, allow: bool, _message: Option<&str>, _answers: Option<&BTreeMap<String, Vec<String>>>, _mode: Option<&str>) -> Value {
        let options = held["options"].as_array().cloned().unwrap_or_default();
        let pick = |kinds: &[&str]| kinds.iter().find_map(|kind| options.iter().find(|o| o["kind"] == *kind)).and_then(|o| o["optionId"].as_str());
        let chosen = if allow { pick(&["allow_once", "allow_always"]) } else { pick(&["reject_once", "reject_always"]) };
        let outcome = match chosen {
            Some(option) => json!({ "outcome": "selected", "optionId": option }),
            None => json!({ "outcome": "cancelled" }),
        };
        json!({ "jsonrpc": "2.0", "id": held["id"], "result": { "outcome": outcome } })
    }

    fn take_news(&mut self) -> ModelNews {
        std::mem::take(&mut self.news)
    }

    fn choose(&mut self, _model: Option<&str>, _effort: Option<&str>) -> Vec<Value> {
        Vec::new()
    }

    fn held_for(&self, request: &str, tool_input: Value) -> Value {
        json!({ "id": serde_json::from_str::<Value>(request).unwrap_or(Value::Null), "options": tool_input["acpOptions"] })
    }

    /// Ready once the session exists, not on the first record: `initialize` comes first.
    fn ready_on_record(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(fold: &mut Fold, items: &mut Transcript, record: Value) -> (Vec<String>, Signal, Vec<Value>) {
        fold.apply(items, &record)
    }

    fn update(update: Value) -> Value {
        json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "s-1", "update": update } })
    }

    fn opened() -> (Fold, Transcript) {
        let mut fold = Fold::new("gemini", None, "/w");
        let mut items = Transcript::default();
        let start = fold.start();
        assert_eq!((start[0]["method"].as_str(), start[0]["params"]["protocolVersion"].as_u64()), (Some("initialize"), Some(1)));
        assert_eq!(start[0]["params"]["clientCapabilities"]["terminal"], false, "ktrlr owns no terminals for the agent yet");
        let (_, _, out) = run(&mut fold, &mut items, json!({ "id": 1, "result": { "protocolVersion": 1, "agentCapabilities": {} } }));
        assert_eq!((out[0]["method"].as_str(), out[0]["params"]["cwd"].as_str()), (Some("session/new"), Some("/w")));
        let (_, signal, _) = run(&mut fold, &mut items, json!({ "id": 2, "result": { "sessionId": "s-1" } }));
        assert_eq!(signal, Signal::SessionId("s-1".into()));
        (fold, items)
    }

    #[test]
    fn a_message_sent_before_the_session_exists_goes_out_once_it_does() {
        let mut fold = Fold::new("gemini", None, "/w");
        let mut items = Transcript::default();
        fold.start();
        assert!(fold.send("hi", &Attachments::default()).is_empty());
        run(&mut fold, &mut items, json!({ "id": 1, "result": { "agentCapabilities": {} } }));
        let (_, _, out) = run(&mut fold, &mut items, json!({ "id": 2, "result": { "sessionId": "s-1" } }));
        assert_eq!(out.len(), 1);
        assert_eq!((out[0]["method"].as_str(), out[0]["params"]["sessionId"].as_str(), out[0]["params"]["prompt"][0]["text"].as_str()), (Some("session/prompt"), Some("s-1"), Some("hi")));
    }

    #[test]
    fn chunks_of_one_kind_grow_one_item_until_another_kind_or_a_tool_comes_between() {
        let (mut fold, mut items) = opened();
        fold.send("go", &Attachments { files: vec!["/w/notes.md".into()], ..Attachments::default() });
        for record in [
            update(json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "Thinking" } })),
            update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Hel" } })),
            update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "lo" } })),
            update(json!({ "sessionUpdate": "tool_call", "toolCallId": "c1", "title": "Run ls", "kind": "execute", "status": "pending", "rawInput": { "command": "ls" } })),
            update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed", "content": [{ "type": "content", "content": { "type": "text", "text": "a.txt" } }] })),
            update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Done" } })),
            update(json!({ "sessionUpdate": "some_future_kind", "anything": 1 })),
        ] {
            run(&mut fold, &mut items, record);
        }
        let shown: Vec<(ItemKind, &str)> = items.items.iter().map(|i| (i.kind, i.text.as_str())).collect();
        assert_eq!(shown, [(ItemKind::Thinking, "Thinking"), (ItemKind::Assistant, "Hello"), (ItemKind::Tool, ""), (ItemKind::Assistant, "Done")]);
        let tool = items.items[2].tool.as_ref().unwrap();
        assert_eq!(
            (tool.name.as_str(), tool.input["command"].as_str(), tool.input["description"].as_str(), tool.output.as_str(), tool.status),
            ("execute", Some("ls"), Some("Run ls"), "a.txt", ToolStatus::Done)
        );
        let (_, signal, _) = run(&mut fold, &mut items, json!({ "id": 3, "result": { "stopReason": "end_turn" } }));
        assert_eq!(signal, Signal::TurnDone { error: None });
    }

    #[test]
    fn a_permission_request_asks_and_the_answer_picks_the_agents_own_option() {
        let (mut fold, mut items) = opened();
        let options = json!([
            { "optionId": "yes-always", "name": "Always allow", "kind": "allow_always" },
            { "optionId": "yes", "name": "Allow", "kind": "allow_once" },
            { "optionId": "no", "name": "Reject", "kind": "reject_once" },
        ]);
        let request = json!({ "jsonrpc": "2.0", "id": 7, "method": "session/request_permission", "params": { "sessionId": "s-1", "toolCall": { "toolCallId": "c1", "title": "Edit a.rs", "kind": "edit" }, "options": options } });
        let (changed, signal, out) = run(&mut fold, &mut items, request);
        assert_eq!((changed, signal, out.len()), (vec!["c1".to_owned()], Signal::Asking { request: "7".into(), tool: "c1".into() }, 0));
        let held = fold.held_for("7", items.get("c1").unwrap().tool.as_ref().unwrap().input.clone());
        assert_eq!(fold.answer("7", &held, true, None, None, None), json!({ "jsonrpc": "2.0", "id": 7, "result": { "outcome": { "outcome": "selected", "optionId": "yes" } } }));
        assert_eq!(fold.answer("7", &held, false, None, None, None)["result"]["outcome"]["optionId"], "no");
        let none = fold.held_for("8", json!({}));
        assert_eq!(fold.answer("8", &none, true, None, None, None)["result"]["outcome"], json!({ "outcome": "cancelled" }));
    }

    #[test]
    fn a_held_session_loads_when_the_agent_can_and_otherwise_starts_anew_with_a_note() {
        let mut fold = Fold::new("gemini", Some("s-old".into()), "/w");
        let mut items = Transcript::default();
        fold.start();
        let (_, _, out) = run(&mut fold, &mut items, json!({ "id": 1, "result": { "agentCapabilities": { "loadSession": true } } }));
        assert_eq!((out[0]["method"].as_str(), out[0]["params"]["sessionId"].as_str()), (Some("session/load"), Some("s-old")));
        run(&mut fold, &mut items, update(json!({ "sessionUpdate": "user_message_chunk", "content": { "type": "text", "text": "earlier" } })));
        let (_, signal, _) = run(&mut fold, &mut items, json!({ "id": 2, "result": null }));
        assert_eq!(signal, Signal::SessionId("s-old".into()));
        assert_eq!((items.items[0].kind, items.items[0].streaming), (ItemKind::User, false), "a replay is finished history");

        let mut fold = Fold::new("copilot", Some("s-old".into()), "/w");
        let mut items = Transcript::default();
        fold.start();
        let (changed, _, out) = run(&mut fold, &mut items, json!({ "id": 1, "result": { "agentCapabilities": {} } }));
        assert_eq!(out[0]["method"], "session/new");
        assert_eq!(items.get(&changed[0]).unwrap().text, "copilot cannot reload earlier turns, so they show only in its terminal.");
    }

    #[test]
    fn the_cancel_is_a_notification_and_a_failed_prompt_ends_the_turn_with_its_error() {
        let (mut fold, mut items) = opened();
        fold.send("go", &Attachments::default());
        run(&mut fold, &mut items, json!({ "id": 9, "method": "session/request_permission", "params": { "toolCall": { "toolCallId": "c1" }, "options": [] } }));
        let cancel = fold.interrupt();
        assert_eq!((cancel[0]["method"].as_str(), cancel[0].get("id")), (Some("session/cancel"), None));
        assert_eq!(cancel[1], json!({ "jsonrpc": "2.0", "id": 9, "result": { "outcome": { "outcome": "cancelled" } } }), "the open request is answered");
        assert_eq!(fold.interrupt().len(), 1, "once");
        let (_, signal, _) = run(&mut fold, &mut items, json!({ "id": 3, "error": { "code": -32603, "message": "quota exceeded" } }));
        assert_eq!(signal, Signal::TurnDone { error: Some("quota exceeded".into()) });
    }

    #[test]
    fn a_program_enters_acp_mode_and_resumes_in_its_terminal_by_its_own_flag() {
        let gemini = named("gemini").unwrap();
        assert_eq!(gemini.acp_line("gemini --model x"), "gemini --acp --model x");
        assert_eq!(named("opencode").unwrap().acp_line("/opt/bin/opencode"), "/opt/bin/opencode acp");
        assert_eq!(gemini.terminal_line("gemini --resume old --model x", "s-1"), "gemini --model x --resume s-1");
        assert_eq!(gemini.tool_kind("Execute"), Some(ToolKind::Shell));
        assert_eq!(gemini.tool_kind("think"), None);
        assert!(named("claude").is_none(), "claude keeps its native adapter");
    }
}
