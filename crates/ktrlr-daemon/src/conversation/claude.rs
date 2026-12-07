//! claude's structured mode: `claude -p --input-format stream-json --output-format stream-json`.
//! The wire is JSONL both ways. Tested against claude 2.1.337; the records this reads are the
//! ones the Agent SDK reads, and anything else is skipped, so a newer claude degrades to fewer items.

use std::path::{Path, PathBuf};

use ktrlr_ops::agent::conversation::{Item, ItemKind, ToolCall, ToolStatus};
use serde_json::{Value, json};

use super::{Signal, Transcript};

/// The flags that put claude in its structured mode. `--permission-prompt-tool stdio` sends a tool that needs
/// permission to us as a `can_use_tool` control request instead of denying it.
pub(crate) const STRUCTURED_FLAGS: &str = "-p --input-format stream-json --output-format stream-json --verbose --include-partial-messages --permission-prompt-tool stdio";

/// The longest tool output an item keeps. A build log or a file read can be megabytes; the item is for reading at a glance.
const MAX_OUTPUT: usize = 16 * 1024;

/// The line that runs `agent` (the session's claude command) in structured mode on conversation `id`.
pub(crate) fn line(agent: &str, id: &str, resume: bool) -> String {
    let flag = if resume { "--resume" } else { "--session-id" };
    format!("{agent} {flag} {id} {STRUCTURED_FLAGS}")
}

/// The line that runs `agent` in its terminal on conversation `id`.
pub(crate) fn terminal_line(agent: &str, id: &str) -> String {
    format!("{agent} --resume {id}")
}

pub(crate) fn user_message(text: &str) -> Value {
    json!({ "type": "user", "message": { "role": "user", "content": text } })
}

pub(crate) fn interrupt(request_id: &str) -> Value {
    json!({ "type": "control_request", "request_id": request_id, "request": { "subtype": "interrupt" } })
}

pub(crate) fn answer(request_id: &str, input: &Value, allow: bool, message: Option<&str>) -> Value {
    let response = if allow {
        json!({ "behavior": "allow", "updatedInput": input })
    } else {
        json!({ "behavior": "deny", "message": message.filter(|m| !m.trim().is_empty()).unwrap_or("The person declined this tool call.") })
    };
    json!({ "type": "control_response", "response": { "subtype": "success", "request_id": request_id, "response": response } })
}

/// claude's folder for a working folder's conversations: every character that is not a letter, a digit or `-` becomes `-`.
fn project_dir_name(cwd: &str) -> String {
    cwd.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' }).collect()
}

/// The transcript file of conversation `id`, wherever claude keeps it.
pub(crate) fn transcript_file(config_dir: &Path, cwd: &str, id: &str) -> Option<PathBuf> {
    let file = format!("{id}.jsonl");
    let projects = config_dir.join("projects");
    let direct = projects.join(project_dir_name(cwd)).join(&file);
    if direct.is_file() {
        return Some(direct);
    }
    // A folder claude saw through a symlink (/tmp on macOS) sits under its real path's name.
    std::fs::read_dir(&projects).ok()?.flatten().map(|entry| entry.path().join(&file)).find(|path| path.is_file())
}

/// The newest conversation claude holds for `cwd` that changed at or after `since`: the agent of a session started
/// without a conversation id. Older ones belong to whoever used the folder before the session, which a session on a
/// shared folder (`--path`) must not take over.
pub(crate) fn newest_conversation(config_dir: &Path, cwd: &str, since: std::time::SystemTime) -> Option<String> {
    let dirs = [cwd.to_owned(), std::fs::canonicalize(cwd).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()];
    dirs.iter()
        .filter(|d| !d.is_empty())
        .filter_map(|d| std::fs::read_dir(config_dir.join("projects").join(project_dir_name(d))).ok())
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|e| e == "jsonl"))
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path().file_stem()?.to_string_lossy().into_owned())))
        .filter(|(modified, _)| *modified >= since)
        .max()
        .map(|(_, id)| id)
}

/// Folds claude's records into items. The same fold reads the live stream and a transcript file: their `user` and
/// `assistant` records carry the same `message.content`.
#[derive(Default)]
pub(crate) struct Fold {
    /// The message the partial stream is in, and the block index each `content_block_start` opened.
    stream_message: Option<String>,
    /// Blocks seen per message id: claude sends each content block of a message as its own `assistant` record.
    blocks: std::collections::HashMap<String, usize>,
    /// The tool call each streaming `tool_use` block writes, by block id, and its input JSON so far: claude streams a
    /// tool's input as partial JSON, which parses only once the block stops.
    tool_blocks: std::collections::HashMap<String, String>,
    partial_input: std::collections::HashMap<String, String>,
}

impl Fold {
    /// Applies one record. Answers the ids of the items it changed and what the runtime has to do.
    pub(crate) fn apply(&mut self, items: &mut Transcript, record: &Value) -> (Vec<String>, Signal) {
        match record["type"].as_str().unwrap_or_default() {
            "system" if record["subtype"] == "init" => (Vec::new(), record["session_id"].as_str().map_or(Signal::None, |id| Signal::SessionId(id.to_owned()))),
            "stream_event" => (self.stream(items, &record["event"]), Signal::None),
            "assistant" => (self.assistant(items, record), Signal::None),
            "user" => (user(items, record), Signal::None),
            "result" => {
                let error = (record["is_error"] == true || record["subtype"] != "success").then(|| record["result"].as_str().or(record["subtype"].as_str()).unwrap_or("the turn failed").to_owned());
                (Vec::new(), Signal::TurnDone { error })
            }
            "control_request" if record["request"]["subtype"] == "can_use_tool" => {
                let request = &record["request"];
                let Some(request_id) = record["request_id"].as_str() else { return (Vec::new(), Signal::None) };
                let tool_id = request["tool_use_id"].as_str().map(str::to_owned).unwrap_or_else(|| format!("ask-{request_id}"));
                let item = items.entry(&tool_id, || Item { id: tool_id.clone(), kind: ItemKind::Tool, text: String::new(), tool: Some(ToolCall { name: request["tool_name"].as_str().unwrap_or_default().to_owned(), input: request["input"].clone(), ..ToolCall::default() }), streaming: false, started_at: None, ended_at: None });
                if let Some(tool) = item.tool.as_mut() {
                    tool.status = ToolStatus::Asking;
                    tool.request = Some(request_id.to_owned());
                    if tool.input.is_null() {
                        tool.input = request["input"].clone();
                    }
                }
                (vec![tool_id.clone()], Signal::Asking { request: request_id.to_owned(), tool: tool_id })
            }
            _ => (Vec::new(), Signal::None),
        }
    }

    fn stream(&mut self, items: &mut Transcript, event: &Value) -> Vec<String> {
        let block = &event["content_block"];
        match (event["type"].as_str().unwrap_or_default(), block["type"].as_str().or(event["delta"]["type"].as_str()).unwrap_or_default()) {
            ("message_start", _) => {
                self.stream_message = event["message"]["id"].as_str().map(str::to_owned);
                Vec::new()
            }
            ("content_block_start", "text") => self.grow(items, event, ItemKind::Assistant, ""),
            ("content_block_start", "thinking") => self.grow(items, event, ItemKind::Thinking, ""),
            ("content_block_start", "tool_use") => {
                let (Some(block_id), Some(id)) = (self.stream_block_id(event), block["id"].as_str()) else { return Vec::new() };
                let tool = ToolCall { name: block["name"].as_str().unwrap_or_default().to_owned(), input: Value::Null, ..ToolCall::default() };
                items.entry(id, || Item { id: id.to_owned(), kind: ItemKind::Tool, text: String::new(), tool: Some(tool), streaming: true, started_at: None, ended_at: None });
                self.tool_blocks.insert(block_id, id.to_owned());
                vec![id.to_owned()]
            }
            ("content_block_delta", "text_delta") => self.grow(items, event, ItemKind::Assistant, event["delta"]["text"].as_str().unwrap_or_default()),
            ("content_block_delta", "thinking_delta") => self.grow(items, event, ItemKind::Thinking, event["delta"]["thinking"].as_str().unwrap_or_default()),
            ("content_block_delta", "input_json_delta") => {
                let Some(id) = self.stream_block_id(event).and_then(|b| self.tool_blocks.get(&b)).cloned() else { return Vec::new() };
                let raw = self.partial_input.entry(id.clone()).or_default();
                raw.push_str(event["delta"]["partial_json"].as_str().unwrap_or_default());
                let input = partial_fields(raw);
                let Some(tool) = items.entry(&id, || Item { id: id.clone(), kind: ItemKind::Tool, text: String::new(), tool: Some(ToolCall::default()), streaming: true, started_at: None, ended_at: None }).tool.as_mut() else { return Vec::new() };
                if tool.input != input {
                    tool.input = input;
                    return vec![id];
                }
                Vec::new()
            }
            ("content_block_stop", _) => {
                let Some(block_id) = self.stream_block_id(event) else { return Vec::new() };
                if let Some(id) = self.tool_blocks.remove(&block_id) {
                    let raw = self.partial_input.remove(&id).unwrap_or_default();
                    let item = items.entry(&id, || Item { id: id.clone(), kind: ItemKind::Tool, text: String::new(), tool: Some(ToolCall::default()), streaming: true, started_at: None, ended_at: None });
                    item.streaming = false;
                    if let (Some(tool), Ok(input)) = (item.tool.as_mut(), serde_json::from_str::<Value>(if raw.trim().is_empty() { "{}" } else { &raw })) {
                        tool.input = input;
                    }
                    return vec![id];
                }
                // A thought is done when its block stops; an answer's text waits for its `assistant` record, which settles it.
                match items.get_mut(&block_id).filter(|i| i.kind == ItemKind::Thinking && i.streaming) {
                    Some(item) => {
                        item.streaming = false;
                        vec![block_id]
                    }
                    None => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }

    /// Opens or grows the streaming text or thought of the event's block.
    fn grow(&self, items: &mut Transcript, event: &Value, kind: ItemKind, delta: &str) -> Vec<String> {
        let Some(id) = self.stream_block_id(event) else { return Vec::new() };
        let item = items.entry(&id, || Item { id: id.clone(), kind, text: String::new(), tool: None, streaming: true, started_at: None, ended_at: None });
        item.text.push_str(delta);
        vec![id]
    }

    fn stream_block_id(&self, event: &Value) -> Option<String> {
        Some(format!("{}:{}", self.stream_message.as_ref()?, event["index"].as_u64()?))
    }

    fn assistant(&mut self, items: &mut Transcript, record: &Value) -> Vec<String> {
        let message = &record["message"];
        let message_id = message["id"].as_str().or(record["uuid"].as_str()).unwrap_or_default().to_owned();
        let mut changed = Vec::new();
        for block in message["content"].as_array().into_iter().flatten() {
            let index = self.blocks.entry(message_id.clone()).or_default();
            let block_id = format!("{message_id}:{index}");
            *index += 1;
            match block["type"].as_str().unwrap_or_default() {
                "text" => {
                    let text = block["text"].as_str().unwrap_or_default().to_owned();
                    let item = items.entry(&block_id, || Item { id: block_id.clone(), kind: ItemKind::Assistant, text: String::new(), tool: None, streaming: false, started_at: None, ended_at: None });
                    item.text = text;
                    item.streaming = false;
                    changed.push(block_id);
                }
                "thinking" => {
                    let text = block["thinking"].as_str().unwrap_or_default();
                    if text.trim().is_empty() && items.get(&block_id).is_none() {
                        continue;
                    }
                    let item = items.entry(&block_id, || Item { id: block_id.clone(), kind: ItemKind::Thinking, text: String::new(), tool: None, streaming: false, started_at: None, ended_at: None });
                    if !text.trim().is_empty() {
                        item.text = text.to_owned();
                    }
                    item.streaming = false;
                    changed.push(block_id);
                }
                "tool_use" => {
                    let Some(id) = block["id"].as_str() else { continue };
                    let item = items.entry(id, || Item { id: id.to_owned(), kind: ItemKind::Tool, text: String::new(), tool: Some(ToolCall::default()), streaming: false, started_at: None, ended_at: None });
                    let tool = item.tool.get_or_insert_with(ToolCall::default);
                    tool.name = block["name"].as_str().unwrap_or_default().to_owned();
                    tool.input = block["input"].clone();
                    item.streaming = false;
                    changed.push(id.to_owned());
                }
                _ => {}
            }
        }
        changed
    }
}

fn user(items: &mut Transcript, record: &Value) -> Vec<String> {
    if record["isMeta"] == true {
        return Vec::new();
    }
    let content = &record["message"]["content"];
    if let Some(text) = content.as_str() {
        return user_text(items, record, text);
    }
    let mut changed = Vec::new();
    let mut texts = Vec::new();
    for block in content.as_array().into_iter().flatten() {
        match block["type"].as_str().unwrap_or_default() {
            "tool_result" => {
                let Some(id) = block["tool_use_id"].as_str() else { continue };
                let item = items.entry(id, || Item { id: id.to_owned(), kind: ItemKind::Tool, text: String::new(), tool: Some(ToolCall::default()), streaming: false, started_at: None, ended_at: None });
                let tool = item.tool.get_or_insert_with(ToolCall::default);
                tool.output = clip(&result_text(&block["content"]));
                tool.request = None;
                tool.status = match (block["is_error"] == true, tool.status) {
                    (_, ToolStatus::Denied) => ToolStatus::Denied,
                    (true, _) => ToolStatus::Failed,
                    (false, _) => ToolStatus::Done,
                };
                changed.push(id.to_owned());
            }
            "text" => texts.push(block["text"].as_str().unwrap_or_default().to_owned()),
            _ => {}
        }
    }
    if !texts.is_empty() {
        changed.extend(user_text(items, record, &texts.join("\n")));
    }
    changed
}

/// A person's message. claude puts its own notes in user records too (`<command-name>`, `<local-command-stdout>`, caveats), which are not the person's words.
fn user_text(items: &mut Transcript, record: &Value, text: &str) -> Vec<String> {
    let trimmed = text.trim_start();
    if trimmed.is_empty() || trimmed.starts_with("<command-") || trimmed.starts_with("<local-command") || trimmed.starts_with("Caveat:") || trimmed.starts_with("[Request interrupted") {
        return Vec::new();
    }
    let Some(id) = record["uuid"].as_str() else { return Vec::new() };
    items.entry(id, || Item { id: id.to_owned(), kind: ItemKind::User, text: text.to_owned(), tool: None, streaming: false, started_at: None, ended_at: None });
    vec![id.to_owned()]
}

/// The fields of a tool's input that are already whole in its partial JSON, for a row that names what the tool is
/// about to touch ("Writing src/lib.rs") before claude has finished writing the input.
fn partial_fields(raw: &str) -> Value {
    let mut fields = serde_json::Map::new();
    for key in ["command", "description", "file_path", "notebook_path", "path", "pattern", "url", "query", "prompt"] {
        let Some(at) = raw.find(&format!("\"{key}\"")) else { continue };
        let rest = raw[at + key.len() + 2..].trim_start();
        let Some(rest) = rest.strip_prefix(':').map(str::trim_start).and_then(|r| r.strip_prefix('"')) else { continue };
        let mut escaped = false;
        let Some(end) = rest.char_indices().find(|&(_, c)| {
            let closes = c == '"' && !escaped;
            escaped = c == '\\' && !escaped;
            closes
        }).map(|(i, _)| i) else { continue };
        if let Ok(value) = serde_json::from_str::<String>(&format!("\"{}\"", &rest[..end])) {
            fields.insert(key.to_owned(), Value::String(value));
        }
    }
    Value::Object(fields)
}

fn result_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

pub(crate) fn clip(text: &str) -> String {
    if text.len() <= MAX_OUTPUT {
        return text.to_owned();
    }
    let mut end = MAX_OUTPUT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n... ({} more bytes)", &text[..end], text.len() - end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fold(records: &[Value]) -> (Transcript, Vec<Signal>) {
        let mut items = Transcript::default();
        let mut fold = Fold::default();
        let signals = records.iter().map(|r| fold.apply(&mut items, r).1).collect();
        (items, signals)
    }

    #[test]
    fn a_turn_with_a_tool_folds_into_user_tool_and_answer_items() {
        let (items, signals) = fold(&[
            json!({"type":"system","subtype":"init","session_id":"c1"}),
            json!({"type":"user","uuid":"u1","message":{"role":"user","content":"make a file"}}),
            json!({"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"toolu_1","name":"Write","input":{"file_path":"a.txt","content":"apple"}}]}}),
            json!({"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Write","input":{"file_path":"a.txt","content":"apple"},"tool_use_id":"toolu_1"}}),
            json!({"type":"user","message":{"role":"user","content":[{"tool_use_id":"toolu_1","type":"tool_result","content":"File created","is_error":false}]}}),
            json!({"type":"assistant","message":{"id":"m2","content":[{"type":"text","text":"Done."}]}}),
            json!({"type":"result","subtype":"success","is_error":false,"result":"Done."}),
        ]);
        assert_eq!(signals[0], Signal::SessionId("c1".into()));
        assert_eq!(signals[3], Signal::Asking { request: "r1".into(), tool: "toolu_1".into() });
        assert_eq!(signals[6], Signal::TurnDone { error: None });
        let kinds: Vec<ItemKind> = items.items.iter().map(|i| i.kind).collect();
        assert_eq!(kinds, [ItemKind::User, ItemKind::Tool, ItemKind::Assistant]);
        let tool = items.items[1].tool.as_ref().unwrap();
        assert_eq!((tool.name.as_str(), tool.status, tool.output.as_str(), tool.request.as_deref()), ("Write", ToolStatus::Done, "File created", None));
        assert_eq!(items.items[2].text, "Done.");
    }

    #[test]
    fn streamed_text_grows_one_item_that_the_full_record_settles() {
        let (items, _) = fold(&[
            json!({"type":"stream_event","event":{"type":"message_start","message":{"id":"m1"}}}),
            json!({"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}),
            json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Hel"}}}),
            json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"lo"}}}),
        ]);
        assert_eq!((items.items.len(), items.items[0].text.as_str(), items.items[0].streaming), (1, "Hello", true));
        let mut items = items;
        Fold::default().apply(&mut items, &json!({"type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"Hello."}]}}));
        assert_eq!((items.items.len(), items.items[0].text.as_str(), items.items[0].streaming), (1, "Hello.", false));
    }

    fn stream(index: u64, event: Value) -> Value {
        let mut event = event;
        event["index"] = json!(index);
        json!({"type": "stream_event", "event": event})
    }

    #[test]
    fn a_thought_streams_and_ends_when_its_block_stops() {
        let (items, _) = fold(&[
            json!({"type":"stream_event","event":{"type":"message_start","message":{"id":"m1"}}}),
            stream(0, json!({"type":"content_block_start","content_block":{"type":"thinking","thinking":""}})),
            stream(0, json!({"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"Look at "}})),
            stream(0, json!({"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"the route"}})),
        ]);
        assert_eq!((items.items[0].kind, items.items[0].text.as_str(), items.items[0].streaming), (ItemKind::Thinking, "Look at the route", true));
        let mut items = items;
        let mut fold = Fold { stream_message: Some("m1".into()), ..Fold::default() };
        fold.apply(&mut items, &stream(0, json!({"type":"content_block_stop"})));
        assert!(!items.items[0].streaming);
        fold.apply(&mut items, &json!({"type":"assistant","message":{"id":"m1","content":[{"type":"thinking","thinking":"","signature":"s"}]}}));
        assert_eq!((items.items.len(), items.items[0].text.as_str()), (1, "Look at the route"), "a record without the text keeps the streamed thought");
    }

    #[test]
    fn a_tool_row_opens_at_its_block_start_and_names_its_file_before_the_input_is_whole() {
        let mut items = Transcript::default();
        let mut fold = Fold::default();
        fold.apply(&mut items, &json!({"type":"stream_event","event":{"type":"message_start","message":{"id":"m1"}}}));
        let (changed, _) = fold.apply(&mut items, &stream(1, json!({"type":"content_block_start","content_block":{"type":"tool_use","id":"toolu_1","name":"Write","input":{}}})));
        assert_eq!(changed, ["toolu_1"]);
        assert_eq!((items.items[0].kind, items.items[0].streaming, items.items[0].tool.as_ref().unwrap().name.as_str()), (ItemKind::Tool, true, "Write"));
        for part in [r#"{"file_pa"#, r#"th": "src/lo"#, r#"gin.ts", "content": "export "#] {
            fold.apply(&mut items, &stream(1, json!({"type":"content_block_delta","delta":{"type":"input_json_delta","partial_json": part}})));
        }
        assert_eq!(items.items[0].tool.as_ref().unwrap().input, json!({"file_path": "src/login.ts"}), "only whole fields, never the half-written content");
        fold.apply(&mut items, &stream(1, json!({"type":"content_block_delta","delta":{"type":"input_json_delta","partial_json": r#"const x = \"y\";"}"#}})));
        fold.apply(&mut items, &stream(1, json!({"type":"content_block_stop"})));
        let item = &items.items[0];
        assert_eq!((item.streaming, &item.tool.as_ref().unwrap().input), (false, &json!({"file_path": "src/login.ts", "content": "export const x = \"y\";"})));
    }

    #[test]
    fn partial_input_keeps_escapes_and_skips_open_strings() {
        assert_eq!(partial_fields(r#"{"command": "echo \"hi\" && ls", "descr"#), json!({"command": "echo \"hi\" && ls"}));
        assert_eq!(partial_fields(r#"{"command": "echo \"#), json!({}));
        assert_eq!(partial_fields(r#"{"path":"a\\b"}"#), json!({"path": "a\\b"}));
    }

    #[test]
    fn each_block_of_a_message_is_its_own_item_in_order() {
        let (items, _) = fold(&[
            json!({"type":"assistant","message":{"id":"m1","content":[{"type":"thinking","thinking":"plan"}]}}),
            json!({"type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"first"}]}}),
            json!({"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ls"}}]}}),
        ]);
        let ids: Vec<&str> = items.items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["m1:0", "m1:1", "t1"]);
    }

    #[test]
    fn claudes_own_notes_and_meta_records_are_not_the_persons_messages() {
        let (items, _) = fold(&[
            json!({"type":"user","uuid":"u1","isMeta":true,"message":{"content":"hidden"}}),
            json!({"type":"user","uuid":"u2","message":{"content":"<command-name>/clear</command-name>"}}),
            json!({"type":"user","uuid":"u3","message":{"content":[{"type":"text","text":"real"}]}}),
        ]);
        assert_eq!(items.items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(), ["real"]);
    }

    #[test]
    fn a_failed_turn_reports_its_error() {
        let (_, signals) = fold(&[json!({"type":"result","subtype":"error_during_execution","is_error":true})]);
        assert_eq!(signals[0], Signal::TurnDone { error: Some("error_during_execution".into()) });
    }

    #[test]
    fn long_tool_output_is_clipped_on_a_char_boundary() {
        let text = "é".repeat(MAX_OUTPUT);
        let clipped = clip(&text);
        assert!(clipped.len() < text.len() && clipped.contains("more bytes"));
    }

    #[test]
    fn lines_resume_or_name_the_conversation() {
        assert_eq!(line("claude --x", "id1", true), format!("claude --x --resume id1 {STRUCTURED_FLAGS}"));
        assert!(line("claude", "id1", false).starts_with("claude --session-id id1 -p "));
        assert_eq!(terminal_line("claude --x", "id1"), "claude --x --resume id1");
    }

    #[test]
    fn a_transcript_is_found_under_its_folders_name_or_any_project() {
        let config = tempfile::tempdir().unwrap();
        let named = config.path().join("projects/-work-my-repo");
        std::fs::create_dir_all(&named).unwrap();
        std::fs::write(named.join("c1.jsonl"), "").unwrap();
        assert_eq!(transcript_file(config.path(), "/work/my.repo", "c1"), Some(named.join("c1.jsonl")));
        let other = config.path().join("projects/-private-work");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("c2.jsonl"), "").unwrap();
        assert_eq!(transcript_file(config.path(), "/work", "c2"), Some(other.join("c2.jsonl")));
        assert_eq!(transcript_file(config.path(), "/work", "c3"), None);
        let epoch = std::time::UNIX_EPOCH;
        assert_eq!(newest_conversation(config.path(), "/work/my.repo", epoch).as_deref(), Some("c1"));
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        assert_eq!(newest_conversation(config.path(), "/work/my.repo", later), None, "a conversation from before the session is not its own");
    }
}
