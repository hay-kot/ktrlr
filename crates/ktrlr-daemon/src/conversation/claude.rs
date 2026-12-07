//! claude's structured mode: `claude -p --input-format stream-json --output-format stream-json`.
//! The wire is JSONL both ways. Tested against claude 2.1.337; the records this reads are the
//! ones the Agent SDK reads, and anything else is skipped, so a newer claude degrades to fewer items.

use std::path::{Path, PathBuf};

use ktrlr_ops::agent::conversation::{Item, ItemKind, ToolCall, ToolStatus};
use serde_json::{Value, json};

use super::Transcript;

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

/// What one record asks of the runtime besides changing items.
#[derive(Debug, PartialEq)]
pub(crate) enum Signal {
    None,
    /// A turn ended.
    TurnDone { error: Option<String> },
    /// A tool waits for an answer: (request id, tool item id).
    Asking { request: String, tool: String },
    /// The conversation's id, as claude reports it.
    SessionId(String),
}

/// Folds claude's records into items. The same fold reads the live stream and a transcript file: their `user` and
/// `assistant` records carry the same `message.content`.
#[derive(Default)]
pub(crate) struct Fold {
    /// The message the partial stream is in, and the block index each `content_block_start` opened.
    stream_message: Option<String>,
    /// Blocks seen per message id: claude sends each content block of a message as its own `assistant` record.
    blocks: std::collections::HashMap<String, usize>,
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
                let item = items.entry(&tool_id, || Item { id: tool_id.clone(), kind: ItemKind::Tool, text: String::new(), tool: Some(ToolCall { name: request["tool_name"].as_str().unwrap_or_default().to_owned(), input: request["input"].clone(), ..ToolCall::default() }), streaming: false });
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
        match event["type"].as_str().unwrap_or_default() {
            "message_start" => {
                self.stream_message = event["message"]["id"].as_str().map(str::to_owned);
                Vec::new()
            }
            "content_block_start" if event["content_block"]["type"] == "text" => {
                let Some(id) = self.stream_block_id(event) else { return Vec::new() };
                items.entry(&id, || Item { id: id.clone(), kind: ItemKind::Assistant, text: String::new(), tool: None, streaming: true });
                vec![id]
            }
            "content_block_delta" if event["delta"]["type"] == "text_delta" => {
                let Some(id) = self.stream_block_id(event) else { return Vec::new() };
                let delta = event["delta"]["text"].as_str().unwrap_or_default();
                let item = items.entry(&id, || Item { id: id.clone(), kind: ItemKind::Assistant, text: String::new(), tool: None, streaming: true });
                item.text.push_str(delta);
                vec![id]
            }
            _ => Vec::new(),
        }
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
                    let item = items.entry(&block_id, || Item { id: block_id.clone(), kind: ItemKind::Assistant, text: String::new(), tool: None, streaming: false });
                    item.text = text;
                    item.streaming = false;
                    changed.push(block_id);
                }
                "thinking" => {
                    let text = block["thinking"].as_str().unwrap_or_default();
                    if text.trim().is_empty() {
                        continue;
                    }
                    items.entry(&block_id, || Item { id: block_id.clone(), kind: ItemKind::Thinking, text: text.to_owned(), tool: None, streaming: false });
                    changed.push(block_id);
                }
                "tool_use" => {
                    let Some(id) = block["id"].as_str() else { continue };
                    let item = items.entry(id, || Item { id: id.to_owned(), kind: ItemKind::Tool, text: String::new(), tool: Some(ToolCall::default()), streaming: false });
                    let tool = item.tool.get_or_insert_with(ToolCall::default);
                    tool.name = block["name"].as_str().unwrap_or_default().to_owned();
                    tool.input = block["input"].clone();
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
                let item = items.entry(id, || Item { id: id.to_owned(), kind: ItemKind::Tool, text: String::new(), tool: Some(ToolCall::default()), streaming: false });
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
    items.entry(id, || Item { id: id.to_owned(), kind: ItemKind::User, text: text.to_owned(), tool: None, streaming: false });
    vec![id.to_owned()]
}

fn result_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

fn clip(text: &str) -> String {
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
        Fold { stream_message: None, blocks: Default::default() }.apply(&mut items, &json!({"type":"assistant","message":{"id":"m1","content":[{"type":"text","text":"Hello."}]}}));
        assert_eq!((items.items.len(), items.items[0].text.as_str(), items.items[0].streaming), (1, "Hello.", false));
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
