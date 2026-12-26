//! codex's rollout files without codex's process: the writer for `AgentAdapter::write_history` and a reader that folds
//! a rollout's `response_item` lines into items, for `session.switch` (`.hive/design-docs/2026-12-09-agent-switch.html`).
//!
//! The format is what codex-cli 0.174.0 resumed when a conversation was rewritten by hand: a `session_meta`, each
//! message as a `response_item` and an `event_msg` (codex titles the thread by the first user event, and its app
//! server lists a thread's messages from the events), tool calls and their outputs under one
//! `call_id`, and no reasoning (codex encrypts it). ktrlr never touches codex's `state_5.sqlite` or
//! `session_index.jsonl`: codex adds its own thread row when it first resumes a rollout it finds by id.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use jiff::tz::TimeZone;
use ktrlr_ops::agent::conversation::{Item, ItemKind, ToolCall, ToolKind, ToolStatus};
use serde_json::{Map, Value, json};

use super::Transcript;
use super::adapter::{self, MAX_OUTPUT, clip, settle};
use super::write::{self, Call, Step};

/// The codex version whose rollouts the writer follows.
const WRITER_VERSION: &str = "0.174.0";

/// The user messages codex injects into a thread itself. They are not the person's words.
const INJECTED: [&str; 7] = ["<environment_context", "<user_instructions", "<skills_instructions", "<turn_aborted", "<permissions", "<collaboration_mode", "# AGENTS.md instructions"];

/// Writes `items` as a new codex rollout under `home` and answers the thread id. The folder and the file name carry
/// the start time in `zone` (the machine's own, as codex files its own).
pub(super) fn write_rollout(home: &Path, cwd: &str, items: &[Item], now_ms: i64, zone: &TimeZone) -> Result<String, String> {
    let steps = write::steps(items);
    let started = now_ms - 3 * steps.len() as i64 - 2;
    let id = write::uuid_v7(started);
    let mut writer = Writer { at_ms: started, cwd, custom: HashSet::new(), records: Vec::new() };
    writer.record(
        "session_meta",
        json!({
            "session_id": id, "id": id, "timestamp": write::iso(started), "cwd": cwd, "originator": "codex_exec",
            "cli_version": WRITER_VERSION, "source": "exec", "thread_source": "user", "model_provider": "openai",
        }),
    );
    for (at, step) in steps.iter().enumerate() {
        writer.step(step, matches!(steps.get(at + 1), None | Some(Step::User(_))));
    }
    let (folder, name) = location(home, started, &id, zone);
    write::write_atomically(&folder, &name, &writer.records)?;
    Ok(id)
}

/// The day folder and file name of a rollout that started at `at_ms`.
fn location(home: &Path, at_ms: i64, id: &str, zone: &TimeZone) -> (PathBuf, String) {
    let local = jiff::Timestamp::from_millisecond(at_ms).unwrap_or(jiff::Timestamp::UNIX_EPOCH).to_zoned_datetime(zone.clone());
    let folder = home.join("sessions").join(local.strftime("%Y/%m/%d").to_string());
    (folder, format!("rollout-{}-{id}.jsonl", local.strftime("%Y-%m-%dT%H-%M-%S")))
}

struct Writer<'a> {
    at_ms: i64,
    cwd: &'a str,
    /// The calls made as a `custom_tool_call`, whose output has its own type.
    custom: HashSet<String>,
    records: Vec<Value>,
}

impl Writer<'_> {
    fn record(&mut self, kind: &str, payload: Value) {
        self.at_ms += 1;
        self.records.push(json!({ "timestamp": write::iso(self.at_ms), "ordinal": self.records.len(), "type": kind, "payload": payload }));
    }

    /// `ends_turn`: no tool call follows the step before the next person's message, so an assistant message is the
    /// turn's answer and not a comment on the work to come.
    fn step(&mut self, step: &Step, ends_turn: bool) {
        match step {
            Step::User(text) => {
                self.record("response_item", json!({ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": text }] }));
                self.record("event_msg", json!({ "type": "user_message", "message": text, "images": [], "local_images": [], "text_elements": [] }));
            }
            Step::Assistant(text) => {
                self.record("response_item", json!({ "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": text }] }));
                let phase = if ends_turn { "final_answer" } else { "commentary" };
                self.record("event_msg", json!({ "type": "agent_message", "message": text, "phase": phase, "memory_citation": null }));
            }
            Step::Call(call) => {
                let call_id = call_id(&call.id);
                match codex_call(call, self.cwd) {
                    Mapped::Function { name, arguments } => {
                        self.record("response_item", json!({ "type": "function_call", "name": name, "arguments": Value::Object(arguments).to_string(), "call_id": call_id }));
                    }
                    Mapped::Custom { name, input } => {
                        self.custom.insert(call_id.clone());
                        self.record("response_item", json!({ "type": "custom_tool_call", "status": "completed", "name": name, "call_id": call_id, "input": input }));
                    }
                }
            }
            Step::Result(outcome) => {
                let call_id = call_id(&outcome.id);
                let kind = if self.custom.contains(&call_id) { "custom_tool_call_output" } else { "function_call_output" };
                self.record("response_item", json!({ "type": kind, "call_id": call_id, "output": outcome.text }));
            }
        }
    }
}

/// A tool id as codex's calls carry it: `call_` first, at most 64 characters.
fn call_id(id: &str) -> String {
    write::portable_id(&if id.starts_with("call_") { id.to_owned() } else { format!("call_{id}") })
}

/// A call in codex's two kinds of tool: a function with JSON arguments, or a freeform one (`apply_patch`) with text.
enum Mapped {
    Function { name: String, arguments: Map<String, Value> },
    Custom { name: &'static str, input: String },
}

fn function(name: &str, arguments: Value) -> Mapped {
    Mapped::Function { name: name.to_owned(), arguments: write::object(&arguments) }
}

/// The tool a call is in codex. codex has no read, write or search tool: it reads and searches through its shell and
/// writes through `apply_patch`. A call that lacks the fields its kind needs, and any kind with no tool, keeps its
/// own name and input.
fn codex_call(call: &Call, cwd: &str) -> Mapped {
    use write::{edits, object, text_field};
    let input = object(&call.input);
    let file = text_field(&input, &["path", "file_path"]);
    let mapped = match (call.kind, file) {
        (Some(ToolKind::Shell), _) => {
            text_field(&input, &["command", "cmd"]).map(|command| function("exec_command", json!({ "cmd": command, "workdir": text_field(&input, &["workdir", "cwd"]).unwrap_or(cwd) })))
        }
        (Some(ToolKind::Read), Some(file)) => Some(function("exec_command", json!({ "cmd": format!("cat -n {}", shell_word(file)), "workdir": cwd }))),
        (Some(ToolKind::Grep), _) => text_field(&input, &["pattern"]).map(|pattern| {
            let mut command = format!("rg -n -e {}", shell_word(pattern));
            if let Some(glob) = text_field(&input, &["glob"]) {
                command.push_str(&format!(" -g {}", shell_word(glob)));
            }
            if let Some(path) = text_field(&input, &["path"]) {
                command.push_str(&format!(" {}", shell_word(path)));
            }
            function("exec_command", json!({ "cmd": command, "workdir": cwd }))
        }),
        (Some(ToolKind::Glob), _) => text_field(&input, &["pattern"]).map(|pattern| {
            let mut command = format!("rg --files -g {}", shell_word(pattern));
            if let Some(path) = text_field(&input, &["path"]) {
                command.push_str(&format!(" {}", shell_word(path)));
            }
            function("exec_command", json!({ "cmd": command, "workdir": cwd }))
        }),
        (Some(ToolKind::Write), Some(file)) => text_field(&input, &["content"]).map(|content| Mapped::Custom { name: "apply_patch", input: add_patch(file, content) }),
        (Some(ToolKind::Edit), Some(file)) => {
            let edits = edits(&input);
            (!edits.is_empty()).then(|| Mapped::Custom { name: "apply_patch", input: update_patch(file, &edits) })
        }
        _ => None,
    };
    mapped.unwrap_or_else(|| match (call.name.as_str(), input.get("input").and_then(Value::as_str)) {
        ("apply_patch", Some(text)) => Mapped::Custom { name: "apply_patch", input: text.to_owned() },
        ("exec", Some(text)) => Mapped::Custom { name: "exec", input: text.to_owned() },
        _ => Mapped::Function { name: tool_name(&call.name), arguments: input },
    })
}

/// A tool name as codex's API takes it: letters, digits, `_` and `-`.
fn tool_name(name: &str) -> String {
    let clean: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).take(64).collect();
    if clean.is_empty() { "tool".to_owned() } else { clean }
}

/// `word` as one shell word.
fn shell_word(word: &str) -> String {
    if !word.is_empty() && word.chars().all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c)) {
        return word.to_owned();
    }
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// The lines of a text as a patch holds them: a last newline ends a line and does not start another.
fn patch_lines(text: &str) -> Vec<&str> {
    if text.is_empty() { Vec::new() } else { text.strip_suffix('\n').unwrap_or(text).split('\n').collect() }
}

fn add_patch(path: &str, content: &str) -> String {
    let body: String = patch_lines(content).iter().map(|line| format!("+{line}\n")).collect();
    format!("*** Begin Patch\n*** Add File: {path}\n{body}*** End Patch")
}

fn update_patch(path: &str, edits: &[(String, String)]) -> String {
    let mut body = String::new();
    for (old, new) in edits {
        body.push_str("@@\n");
        body.extend(patch_lines(old).iter().map(|line| format!("-{line}\n")));
        body.extend(patch_lines(new).iter().map(|line| format!("+{line}\n")));
    }
    format!("*** Begin Patch\n*** Update File: {path}\n{body}*** End Patch")
}

/// Folds a rollout's lines into items: the person's and the agent's messages, and each tool call with its output.
/// Reasoning, developer messages, the context codex injects as user messages and the event lines (which repeat the
/// messages) are left out.
pub(super) fn read_rollout(text: &str) -> (Transcript, usize) {
    let (records, dropped) = super::store::json_lines(text);
    let mut transcript = Transcript::default();
    let mut messages = 0;
    for record in records.iter().filter(|r| r["type"] == "response_item") {
        let payload = &record["payload"];
        match payload["type"].as_str().unwrap_or_default() {
            "message" => {
                let kind = match payload["role"].as_str() {
                    Some("user") => ItemKind::User,
                    Some("assistant") => ItemKind::Assistant,
                    _ => continue,
                };
                let text = message_text(&payload["content"]);
                let injected = kind == ItemKind::User && INJECTED.iter().any(|tag| text.trim_start().starts_with(tag));
                if text.trim().is_empty() || injected {
                    continue;
                }
                messages += 1;
                let id = format!("m{messages}");
                transcript.entry(&id, || Item { text, ..adapter::item(id.clone(), kind) });
                transcript.recorded_at.extend(super::record_time(record).map(|at| (id, at)));
            }
            "function_call" => {
                let Some(id) = payload["call_id"].as_str() else { continue };
                let name = payload["name"].as_str().unwrap_or_default();
                let arguments = payload["arguments"].as_str().and_then(|text| serde_json::from_str::<Value>(text).ok()).unwrap_or_else(|| json!({ "raw": payload["arguments"] }));
                let (name, input) = function_call(name, arguments);
                add_call(&mut transcript, id, name, input);
            }
            "custom_tool_call" => {
                let Some(id) = payload["call_id"].as_str() else { continue };
                let name = payload["name"].as_str().unwrap_or_default();
                let input = payload["input"].as_str().unwrap_or_default();
                let (name, input) = match name {
                    "apply_patch" => patch_call(input).unwrap_or_else(|| ("apply_patch".to_owned(), json!({ "input": input }))),
                    "exec" => unwrap_exec(input).unwrap_or_else(|| ("exec".to_owned(), json!({ "input": input }))),
                    other => (other.to_owned(), json!({ "input": input })),
                };
                add_call(&mut transcript, id, name, input);
            }
            "function_call_output" | "custom_tool_call_output" => {
                let Some(call) = payload["call_id"].as_str().and_then(|id| transcript.get_mut(id)).and_then(|item| item.tool.as_mut()) else { continue };
                call.output = clip(&output_text(&payload["output"]), MAX_OUTPUT);
            }
            _ => {}
        }
    }
    transcript.items.iter_mut().for_each(settle);
    (transcript, dropped)
}

fn add_call(transcript: &mut Transcript, id: &str, name: String, input: Value) {
    let item = transcript.entry(id, || adapter::item(id.to_owned(), ItemKind::Tool));
    item.tool = Some(ToolCall { name, input, status: ToolStatus::Done, ..ToolCall::default() });
}

/// The text parts of a message's content, one per line.
fn message_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        parts => parts.as_array().into_iter().flatten().filter_map(|part| part["text"].as_str()).collect::<Vec<_>>().join("\n"),
    }
}

/// A tool output as text: a string, or the list of `input_text` parts codex 0.174 writes.
fn output_text(output: &Value) -> String {
    match output {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => {
            let text = message_text(other);
            if text.is_empty() { other.to_string() } else { text }
        }
    }
}

/// A `function_call` as the item shows it: codex's shell tools become `Shell` with a `command`, as the app server's
/// command items do. Any other tool keeps its name and arguments.
fn function_call(name: &str, arguments: Value) -> (String, Value) {
    let command = match name {
        "exec_command" => arguments["cmd"].as_str().map(str::to_owned),
        "shell_command" => arguments["command"].as_str().map(str::to_owned),
        "shell" => match &arguments["command"] {
            Value::String(text) => Some(text.clone()),
            Value::Array(words) => {
                let words: Vec<&str> = words.iter().filter_map(Value::as_str).collect();
                Some(match words.as_slice() {
                    [_, "-lc" | "-c", script] => (*script).to_owned(),
                    all => all.join(" "),
                })
            }
            _ => None,
        },
        _ => None,
    };
    match command {
        Some(command) => {
            let mut input = json!({ "command": command });
            if let Some(dir) = arguments["workdir"].as_str() {
                input["cwd"] = json!(dir);
            }
            ("Shell".to_owned(), input)
        }
        None => (name.to_owned(), arguments),
    }
}

/// An `apply_patch` call as a `Write` or an `Edit`, when the patch changes one file by adding it or by hunks.
fn patch_call(patch: &str) -> Option<(String, Value)> {
    let lines: Vec<&str> = patch.lines().collect();
    let mut files = lines.iter().enumerate().filter(|(_, line)| line.starts_with("*** ") && ["Add File: ", "Update File: ", "Delete File: "].iter().any(|op| line[4..].starts_with(op)));
    let (start, header) = files.next()?;
    if files.next().is_some() || lines.iter().any(|line| line.starts_with("*** Move to: ")) {
        return None;
    }
    let body: Vec<&str> = lines[start + 1..].iter().copied().take_while(|line| !line.starts_with("*** End Patch")).collect();
    match header[4..].split_once(": ")? {
        ("Add File", path) => {
            let content: String = body.iter().filter_map(|line| line.strip_prefix('+')).map(|line| format!("{line}\n")).collect();
            Some(("Write".to_owned(), json!({ "path": path, "content": content })))
        }
        ("Update File", path) => {
            let mut hunks: Vec<(Vec<&str>, Vec<&str>)> = vec![(Vec::new(), Vec::new())];
            for line in body {
                if line.starts_with("@@") {
                    hunks.push((Vec::new(), Vec::new()));
                    continue;
                }
                let (old, new) = hunks.last_mut().expect("a hunk is open");
                match line.split_at_checked(1) {
                    Some(("-", rest)) => old.push(rest),
                    Some(("+", rest)) => new.push(rest),
                    Some((" ", rest)) => {
                        old.push(rest);
                        new.push(rest);
                    }
                    None => {
                        old.push("");
                        new.push("");
                    }
                    _ => {}
                }
            }
            let edits: Vec<Value> = hunks.into_iter().filter(|(old, new)| old != new).map(|(old, new)| json!({ "old_string": old.join("\n"), "new_string": new.join("\n") })).collect();
            match edits.as_slice() {
                [] => None,
                [one] => Some(("Edit".to_owned(), json!({ "path": path, "old_string": one["old_string"], "new_string": one["new_string"] }))),
                _ => Some(("Edit".to_owned(), json!({ "path": path, "edits": edits }))),
            }
        }
        _ => None,
    }
}

/// codex 0.174's native `exec` tool, whose input is JavaScript that calls `tools.apply_patch(...)` or
/// `tools.exec_command(...)`. One patch call and nothing else is the patch's own call; one command and nothing else is
/// a `Shell`. Any other script stays an `exec` call: ktrlr does not run or interpret JavaScript.
fn unwrap_exec(code: &str) -> Option<(String, Value)> {
    let literals = string_literals(code);
    let (patches, commands) = (code.matches("tools.apply_patch(").count(), code.matches("tools.exec_command(").count());
    let after = |key: &str| literals.iter().filter(|(before, _)| before.trim_end().strip_suffix(':').is_some_and(|name| name.trim_end().ends_with(key))).filter_map(|(_, value)| value.clone()).next();
    match (patches, commands) {
        (1, 0) => {
            let mut found = literals.iter().filter_map(|(_, value)| value.as_deref()).filter(|text| text.contains("*** Begin Patch"));
            let (patch, extra) = (found.next()?, found.next());
            // A patch built from several literals shows up as a part, which has no end marker.
            if extra.is_some() || !patch.contains("*** End Patch") { None } else { patch_call(patch) }
        }
        (0, 1) => {
            let command = after("cmd")?;
            let mut input = json!({ "command": command });
            if let Some(dir) = after("workdir") {
                input["cwd"] = json!(dir);
            }
            Some(("Shell".to_owned(), input))
        }
        _ => None,
    }
}

/// The double-quoted string literals of `code`, each with the code before it since the last literal, and its value
/// when it is plain JSON (a JavaScript escape JSON lacks, such as `\x41`, leaves the value out).
fn string_literals(code: &str) -> Vec<(String, Option<String>)> {
    let bytes = code.as_bytes();
    let (mut found, mut from, mut at) = (Vec::new(), 0, 0);
    while at < bytes.len() {
        if bytes[at] != b'"' {
            at += 1;
            continue;
        }
        let mut end = at + 1;
        while end < bytes.len() && bytes[end] != b'"' {
            end += if bytes[end] == b'\\' { 2 } else { 1 };
        }
        if end >= bytes.len() {
            break;
        }
        found.push((code[from..at].to_owned(), serde_json::from_str::<String>(&code[at..=end]).ok()));
        (from, at) = (end + 1, end + 1);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::adapter::{item, set_tool_kind};
    use crate::conversation::store::TranscriptStore as _;
    use crate::conversation::{Agent, claude, codex, pi};

    const CWD: &str = "/work/repo";

    fn tool(id: &str, name: &str, input: Value, output: &str, status: ToolStatus) -> Item {
        Item { tool: Some(ToolCall { name: name.into(), input, output: output.into(), status, ..ToolCall::default() }), ..item(id, ItemKind::Tool) }
    }

    /// A conversation with content made up for the test: text, every tool kind codex maps, and a call that failed.
    fn conversation() -> Vec<Item> {
        vec![
            Item { text: "Write the codeword MANGO-7 to notes.txt".into(), ..item("u1", ItemKind::User) },
            Item { text: "the plan".into(), ..item("t1", ItemKind::Thinking) },
            Item { text: "Writing it now.".into(), ..item("a1", ItemKind::Assistant) },
            tool("toolu_w", "Write", json!({"file_path": "/work/repo/notes.txt", "content": "MANGO-7\nline two\n"}), "File created", ToolStatus::Done),
            tool("toolu_r", "Read", json!({"file_path": "/work/repo/notes.txt"}), "1\tMANGO-7", ToolStatus::Done),
            tool("toolu_e", "Edit", json!({"file_path": "/work/repo/notes.txt", "old_string": "MANGO-7", "new_string": "MANGO-8"}), "edited", ToolStatus::Done),
            tool("toolu_b", "Bash", json!({"command": "cat notes.txt"}), "MANGO-8", ToolStatus::Done),
            tool("toolu_g", "Grep", json!({"pattern": "MANGO", "path": "src"}), "notes.txt:1:MANGO-8", ToolStatus::Done),
            tool("toolu_m", "mcp__fs__stat", json!({"path": "/work/repo"}), "dir", ToolStatus::Done),
            tool("toolu_f", "Bash", json!({"command": "false"}), "exit 1", ToolStatus::Failed),
            Item { text: "Done: the file holds MANGO-8.".into(), ..item("a2", ItemKind::Assistant) },
            Item { text: "Is that all?".into(), ..item("u2", ItemKind::User) },
            Item { text: "Yes.".into(), ..item("a3", ItemKind::Assistant) },
        ]
    }

    fn written(items: &[Item], home: &Path) -> (String, String) {
        let zone = jiff::tz::offset(-6).to_time_zone();
        let id = write_rollout(home, CWD, items, 1_796_849_972_810, &zone).unwrap();
        let file = codex::Store(home.to_owned()).file(CWD, &id).expect("a rollout named for the thread id");
        (id, std::fs::read_to_string(file).unwrap())
    }

    fn read(text: &str) -> Vec<Item> {
        let mut items = read_rollout(text).0.items;
        items.iter_mut().for_each(|i| set_tool_kind(&codex::Adapter, i));
        items
    }

    fn lines(text: &str) -> Vec<Value> {
        text.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    /// What a conversation says, without item ids and times.
    fn shown(items: &[Item]) -> Vec<String> {
        items
            .iter()
            .map(|i| match &i.tool {
                Some(t) => format!("tool {:?} {} {} {:?}", t.kind, t.input, t.output, t.status),
                None => format!("{:?} {}", i.kind, i.text),
            })
            .collect()
    }

    #[test]
    fn the_file_is_named_and_filed_by_local_time_and_holds_one_meta_line_first() {
        let home = tempfile::tempdir().unwrap();
        let (id, text) = written(&conversation(), home.path());
        let records = lines(&text);
        assert_eq!(records[0]["payload"]["timestamp"], "2026-12-09T20:59:32.751Z", "the span of the records ends just before now");
        let names: Vec<String> = std::fs::read_dir(home.path().join("sessions/2026/12/09")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, [format!("rollout-2026-12-09T14-59-32-{id}.jsonl")], "UTC-6 in this test");
        assert_eq!(records[0]["type"], "session_meta");
        assert_eq!(records.iter().filter(|r| r["type"] == "session_meta").count(), 1);
        let meta = &records[0]["payload"];
        assert_eq!((meta["id"].as_str(), meta["cwd"].as_str(), meta["model_provider"].as_str()), (Some(id.as_str()), Some(CWD), Some("openai")));
        assert!(id.as_bytes()[14] == b'7', "a version 7 uuid: {id}");
    }

    #[test]
    fn a_day_in_local_time_can_differ_from_the_utc_day() {
        let home = Path::new("/h");
        let at = 1_796_875_200_000; // 2026-12-10T04:00:00Z
        let (folder, name) = location(home, at, "id-1", &jiff::tz::offset(-6).to_time_zone());
        assert_eq!((folder.as_path(), name.as_str()), (Path::new("/h/sessions/2026/12/09"), "rollout-2026-12-09T22-00-00-id-1.jsonl"));
        let (folder, name) = location(home, at, "id-1", &TimeZone::UTC);
        assert_eq!((folder.as_path(), name.as_str()), (Path::new("/h/sessions/2026/12/10"), "rollout-2026-12-10T04-00-00-id-1.jsonl"));
    }

    #[test]
    fn every_call_has_one_output_under_its_id_and_there_is_no_reasoning() {
        let home = tempfile::tempdir().unwrap();
        let (_, text) = written(&conversation(), home.path());
        let records = lines(&text);
        let items: Vec<&Value> = records.iter().filter(|r| r["type"] == "response_item").map(|r| &r["payload"]).collect();
        assert!(items.iter().all(|p| p["type"] != "reasoning") && !text.contains("the plan") && !text.contains("encrypted"));
        let calls: Vec<(&str, &str)> =
            items.iter().filter(|p| p["type"].as_str().is_some_and(|t| t.ends_with("_call"))).map(|p| (p["type"].as_str().unwrap(), p["call_id"].as_str().unwrap())).collect();
        let outputs: Vec<(&str, &str)> =
            items.iter().filter(|p| p["type"].as_str().is_some_and(|t| t.ends_with("_call_output"))).map(|p| (p["type"].as_str().unwrap(), p["call_id"].as_str().unwrap())).collect();
        assert_eq!(calls.len(), 7);
        assert_eq!(calls.iter().map(|c| c.1).collect::<Vec<_>>(), outputs.iter().map(|c| c.1).collect::<Vec<_>>(), "each output follows its call");
        for (call, output) in calls.iter().zip(&outputs) {
            let custom = call.0 == "custom_tool_call";
            assert_eq!(output.0, if custom { "custom_tool_call_output" } else { "function_call_output" });
            assert!(call.1.starts_with("call_") && call.1.len() <= 64);
        }
        let events: Vec<&str> = records.iter().filter(|r| r["type"] == "event_msg").map(|r| r["payload"]["type"].as_str().unwrap()).collect();
        assert_eq!(events, ["user_message", "agent_message", "agent_message", "user_message", "agent_message"], "one event per message");
        let phases: Vec<&str> = records.iter().filter(|r| r["payload"]["type"] == "agent_message").map(|r| r["payload"]["phase"].as_str().unwrap()).collect();
        assert_eq!(phases, ["commentary", "final_answer", "final_answer"], "a message before a tool call is a comment, the last of a turn is its answer");
        let user = records.iter().position(|r| r["type"] == "event_msg").unwrap();
        assert_eq!((records[user]["payload"]["type"].as_str(), records[user]["payload"]["message"].as_str()), (Some("user_message"), Some("Write the codeword MANGO-7 to notes.txt")));
        assert_eq!(records[user - 1]["payload"]["role"], "user", "the message precedes its event");
    }

    #[test]
    fn tools_go_to_codex_as_patches_and_shell_commands() {
        let home = tempfile::tempdir().unwrap();
        let (_, text) = written(&conversation(), home.path());
        let records = lines(&text);
        let calls: Vec<&Value> = records.iter().map(|r| &r["payload"]).filter(|p| p["type"].as_str().is_some_and(|t| t.ends_with("_call"))).collect();
        let patch = |at: usize| (calls[at]["type"].as_str().unwrap(), calls[at]["name"].as_str().unwrap(), calls[at]["input"].as_str().unwrap());
        assert_eq!(patch(0), ("custom_tool_call", "apply_patch", "*** Begin Patch\n*** Add File: /work/repo/notes.txt\n+MANGO-7\n+line two\n*** End Patch"));
        assert_eq!(patch(2), ("custom_tool_call", "apply_patch", "*** Begin Patch\n*** Update File: /work/repo/notes.txt\n@@\n-MANGO-7\n+MANGO-8\n*** End Patch"));
        let shell = |at: usize| (calls[at]["name"].as_str().unwrap(), serde_json::from_str::<Value>(calls[at]["arguments"].as_str().unwrap()).unwrap());
        assert_eq!(shell(1), ("exec_command", json!({"cmd": "cat -n /work/repo/notes.txt", "workdir": CWD})));
        assert_eq!(shell(3), ("exec_command", json!({"cmd": "cat notes.txt", "workdir": CWD})));
        assert_eq!(shell(4), ("exec_command", json!({"cmd": "rg -n -e MANGO src", "workdir": CWD})));
        assert_eq!(shell(5), ("mcp__fs__stat", json!({"path": "/work/repo"})));
    }

    #[test]
    fn a_rollout_reads_back_as_the_conversation_without_thinking() {
        let home = tempfile::tempdir().unwrap();
        let (_, text) = written(&conversation(), home.path());
        let back = read(&text);
        assert_eq!(
            shown(&back),
            [
                "User Write the codeword MANGO-7 to notes.txt".to_owned(),
                "Assistant Writing it now.".to_owned(),
                format!("tool Some(Write) {} File created Done", json!({"path": "/work/repo/notes.txt", "content": "MANGO-7\nline two\n"})),
                format!("tool Some(Shell) {} 1\tMANGO-7 Done", json!({"command": "cat -n /work/repo/notes.txt", "cwd": CWD})),
                format!("tool Some(Edit) {} edited Done", json!({"path": "/work/repo/notes.txt", "old_string": "MANGO-7", "new_string": "MANGO-8"})),
                format!("tool Some(Shell) {} MANGO-8 Done", json!({"command": "cat notes.txt", "cwd": CWD})),
                format!("tool Some(Shell) {} notes.txt:1:MANGO-8 Done", json!({"command": "rg -n -e MANGO src", "cwd": CWD})),
                format!("tool None {} dir Done", json!({"path": "/work/repo"})),
                format!("tool Some(Shell) {} exit 1 Done", json!({"command": "false", "cwd": CWD})),
                "Assistant Done: the file holds MANGO-8.".to_owned(),
                "User Is that all?".to_owned(),
                "Assistant Yes.".to_owned(),
            ]
        );
        assert!(back.iter().all(|i| i.kind != ItemKind::Thinking));
    }

    #[test]
    fn claude_to_codex_to_claude_keeps_every_call_with_its_path_and_contents() {
        let (a, b, c) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let id = claude::write_transcript(a.path(), CWD, &conversation()).unwrap();
        let mut first = claude::load(&std::fs::read_to_string(a.path().join(format!("{id}.jsonl"))).unwrap()).items;
        first.iter_mut().for_each(|i| set_tool_kind(&claude::Adapter, i));
        let (_, rollout) = written(&first, b.path());
        let second = read(&rollout);
        let id = claude::write_transcript(c.path(), CWD, &second).unwrap();
        let mut third = claude::load(&std::fs::read_to_string(c.path().join(format!("{id}.jsonl"))).unwrap()).items;
        third.iter_mut().for_each(|i| set_tool_kind(&claude::Adapter, i));
        let calls: Vec<(String, Option<ToolKind>, Value, String)> = third.iter().filter_map(|i| i.tool.as_ref()).map(|t| (t.name.clone(), t.kind, t.input.clone(), t.output.clone())).collect();
        assert_eq!(calls.len(), 7, "no call is lost");
        assert_eq!(calls[0], ("Write".into(), Some(ToolKind::Write), json!({"file_path": "/work/repo/notes.txt", "content": "MANGO-7\nline two\n"}), "File created".into()));
        assert_eq!(calls[2], ("Edit".into(), Some(ToolKind::Edit), json!({"file_path": "/work/repo/notes.txt", "old_string": "MANGO-7", "new_string": "MANGO-8"}), "edited".into()));
        assert_eq!(calls[1].1, Some(ToolKind::Shell), "a read comes back as the cat that stood for it");
        assert_eq!(calls[1].2, json!({"command": "cat -n /work/repo/notes.txt"}));
        assert_eq!(calls[3].2, json!({"command": "cat notes.txt"}));
        assert_eq!(calls[5], ("mcp__fs__stat".into(), None, json!({"path": "/work/repo"}), "dir".into()));
        let words: Vec<_> = third.iter().filter(|i| i.tool.is_none()).map(|i| i.text.as_str()).collect();
        assert_eq!(words, ["Write the codeword MANGO-7 to notes.txt", "Writing it now.", "Done: the file holds MANGO-8.", "Is that all?", "Yes."]);
    }

    #[test]
    fn pi_to_codex_to_pi_keeps_every_call() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let items = vec![
            Item { text: "go".into(), ..item("u", ItemKind::User) },
            tool("call_a|fc_1", "write", json!({"path": "a.txt", "content": "hi\n"}), "wrote", ToolStatus::Done),
            tool("call_b|fc_2", "edit", json!({"path": "a.txt", "edits": [{"oldText": "hi", "newText": "yo"}, {"oldText": "x", "newText": "y"}]}), "ok", ToolStatus::Done),
            tool("call_c|fc_3", "bash", json!({"command": "ls"}), "a.txt", ToolStatus::Done),
        ];
        let mut items = items;
        items.iter_mut().for_each(|i| set_tool_kind(&pi::Adapter, i));
        let (_, rollout) = written(&items, a.path());
        let from_codex = read(&rollout);
        let id = pi::write_transcript(b.path(), CWD, &from_codex, None, Agent::Codex).unwrap();
        let file = std::fs::read_dir(b.path()).unwrap().map(|e| e.unwrap().path()).find(|p| p.to_string_lossy().ends_with(&format!("_{id}.jsonl"))).unwrap();
        let mut back = pi::load(&std::fs::read_to_string(file).unwrap()).items;
        back.iter_mut().for_each(|i| set_tool_kind(&pi::Adapter, i));
        let calls: Vec<(String, Value)> = back.iter().filter_map(|i| i.tool.as_ref()).map(|t| (t.name.clone(), t.input.clone())).collect();
        assert_eq!(
            calls,
            [
                ("write".to_owned(), json!({"path": "a.txt", "content": "hi\n"})),
                ("edit".to_owned(), json!({"path": "a.txt", "edits": [{"oldText": "hi", "newText": "yo"}, {"oldText": "x", "newText": "y"}]})),
                ("bash".to_owned(), json!({"command": "ls"})),
            ]
        );
    }

    #[test]
    fn a_pi_session_carried_from_codex_names_an_openai_provider_pi_knows() {
        let dir = tempfile::tempdir().unwrap();
        let assistant_labels = |source: Agent| {
            let id = pi::write_transcript(dir.path(), CWD, &conversation(), Some(("openai-codex".into(), "m".into())), source).unwrap();
            let file = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().path()).find(|p| p.to_string_lossy().ends_with(&format!("_{id}.jsonl"))).unwrap();
            let labels: Vec<(String, String, String)> = lines(&std::fs::read_to_string(file).unwrap())
                .iter()
                .filter(|r| r["message"]["role"] == "assistant")
                .map(|r| (r["message"]["api"].as_str().unwrap().to_owned(), r["message"]["provider"].as_str().unwrap().to_owned(), r["message"]["model"].as_str().unwrap().to_owned()))
                .collect();
            assert!(!labels.is_empty());
            labels.into_iter().next().unwrap()
        };
        assert_eq!(assistant_labels(Agent::Codex), ("openai-codex-responses".into(), "openai-codex".into(), "gpt-5.6-luna".into()));
        assert_eq!(assistant_labels(Agent::Claude), ("anthropic-messages".into(), "anthropic".into(), "claude-haiku-4-5".into()));
    }

    #[test]
    fn injected_context_developer_messages_reasoning_and_events_are_left_out() {
        let text = [
            json!({"type": "session_meta", "payload": {"id": "x"}}),
            json!({"type": "response_item", "payload": {"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "You are Codex"}]}}),
            json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "<environment_context>\n  <cwd>/x</cwd>\n</environment_context>"}]}}),
            json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "# AGENTS.md instructions for /x"}]}}),
            json!({"type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "fix it"}, {"type": "input_image", "image_url": "data:image/png;base64,AA"}]}}),
            json!({"type": "event_msg", "payload": {"type": "user_message", "message": "fix it"}}),
            json!({"type": "response_item", "payload": {"type": "reasoning", "summary": [{"type": "summary_text", "text": "thinking"}], "encrypted_content": "zz"}}),
            json!({"type": "response_item", "payload": {"type": "web_search_call", "action": {}}}),
            json!({"type": "response_item", "payload": {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "on it"}]}}),
            json!({"type": "event_msg", "payload": {"type": "agent_message", "message": "on it"}}),
            json!({"type": "response_item", "payload": {"type": "function_call_output", "call_id": "orphan", "output": "x"}}),
        ]
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
        let items = read(&text);
        assert_eq!(shown(&items), ["User fix it", "Assistant on it"]);
    }

    fn native_exec(code: &str) -> Vec<Item> {
        let text = [
            json!({"type": "response_item", "payload": {"type": "custom_tool_call", "status": "completed", "call_id": "c1", "name": "exec", "input": code}}),
            json!({"type": "response_item", "payload": {"type": "custom_tool_call_output", "call_id": "c1", "output": [{"type": "input_text", "text": "Script completed"}, {"type": "input_text", "text": "{}"}]}}),
        ]
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
        read(&text)
    }

    #[test]
    fn a_native_exec_with_one_patch_is_a_write_or_an_edit() {
        let update = native_exec(
            "const result = await tools.apply_patch(\"*** Begin Patch\\n*** Update File: /w/notes.txt\\n@@\\n The build codeword is TANGERINE-42.\\n Owner: dana\\n+Env: prod\\n*** End Patch\");\ntext(result);\n",
        );
        let tool = update[0].tool.as_ref().unwrap();
        assert_eq!((tool.name.as_str(), tool.kind), ("Edit", Some(ToolKind::Edit)));
        assert_eq!(
            tool.input,
            json!({"path": "/w/notes.txt", "old_string": "The build codeword is TANGERINE-42.\nOwner: dana", "new_string": "The build codeword is TANGERINE-42.\nOwner: dana\nEnv: prod"})
        );
        assert_eq!(tool.output, "Script completed\n{}", "the output list is one text");
        let add = native_exec("const patch = \"*** Begin Patch\\n*** Add File: codex_notes.txt\\n+The deploy codeword is KUMQUAT-7.\\n*** End Patch\";\ntext(await tools.apply_patch(patch));\n");
        let tool = add[0].tool.as_ref().unwrap();
        assert_eq!((tool.name.as_str(), tool.kind), ("Write", Some(ToolKind::Write)));
        assert_eq!(tool.input, json!({"path": "codex_notes.txt", "content": "The deploy codeword is KUMQUAT-7.\n"}));
    }

    #[test]
    fn a_native_exec_with_one_command_is_a_shell_call() {
        let items = native_exec("const r = await tools.exec_command({cmd:\"cat codex_notes.txt\",workdir:\"/w\",yield_time_ms:10000,max_output_tokens:1000});\ntext(r.output);\n");
        let tool = items[0].tool.as_ref().unwrap();
        assert_eq!((tool.name.as_str(), tool.kind), ("Shell", Some(ToolKind::Shell)));
        assert_eq!(tool.input, json!({"command": "cat codex_notes.txt", "cwd": "/w"}));
    }

    #[test]
    fn a_native_exec_with_both_neither_or_a_patch_that_is_not_one_edit_stays_one_exec_call() {
        let both =
            "const patch = \"*** Begin Patch\\n*** Add File: a\\n+x\\n*** End Patch\";\ntext(await tools.apply_patch(patch));\nconst r = await tools.exec_command({cmd:\"cat a\"});\ntext(r.output);\n";
        let neither = "const rows = [1, 2, 3].map((n) => n * 2);\ntext(JSON.stringify(rows));\n";
        let several = "text(await tools.apply_patch(\"*** Begin Patch\\n*** Add File: a\\n+x\\n*** Update File: b\\n@@\\n-y\\n+z\\n*** End Patch\"));\n";
        let delete = "text(await tools.apply_patch(\"*** Begin Patch\\n*** Delete File: a\\n*** End Patch\"));\n";
        let computed = "const p = \"*** Begin Patch\\n*** Add File: a\\n+x\\n\" + \"*** End Patch\";\ntext(await tools.apply_patch(p));\n";
        for code in [both, neither, several, delete, computed] {
            let items = native_exec(code);
            assert_eq!(items.len(), 1);
            let tool = items[0].tool.as_ref().unwrap();
            assert_eq!((tool.name.as_str(), tool.kind, tool.input.clone()), ("exec", None, json!({"input": code})), "{code}");
        }
    }

    #[test]
    fn a_native_exec_call_goes_back_to_codex_as_the_same_exec_call() {
        let code = "const rows = [1, 2];\ntext(JSON.stringify(rows));\n";
        let home = tempfile::tempdir().unwrap();
        let (_, text) = written(&native_exec(code), home.path());
        let calls: Vec<Value> = lines(&text).into_iter().map(|r| r["payload"].clone()).filter(|p| p["type"] == "custom_tool_call").collect();
        assert_eq!((calls[0]["name"].as_str(), calls[0]["input"].as_str()), (Some("exec"), Some(code)));
    }

    #[test]
    fn string_literals_come_with_what_precedes_them_and_decode_only_json_escapes() {
        let found = string_literals("a({cmd: \"x y\", n: \"q\\\"r\"}) \"\\x41\" \"open");
        let shown: Vec<(&str, Option<&str>)> = found.iter().map(|(before, value)| (before.as_str(), value.as_deref())).collect();
        assert_eq!(shown, [("a({cmd: ", Some("x y")), (", n: ", Some("q\"r")), ("}) ", None)]);
    }

    #[test]
    fn a_multi_hunk_update_is_one_edit_with_a_list_and_context_lines_stay_in_both_sides() {
        let patch = "*** Begin Patch\n*** Update File: a.rs\n@@ fn main\n keep\n-old\n+new\n@@\n-x\n+y\n*** End of File\n*** End Patch";
        let (name, input) = patch_call(patch).unwrap();
        assert_eq!(name, "Edit");
        assert_eq!(input, json!({"path": "a.rs", "edits": [{"old_string": "keep\nold", "new_string": "keep\nnew"}, {"old_string": "x", "new_string": "y"}]}));
        assert_eq!(update_patch("a.rs", &[("a".into(), "b".into()), ("c\nd".into(), "e".into())]), "*** Begin Patch\n*** Update File: a.rs\n@@\n-a\n+b\n@@\n-c\n-d\n+e\n*** End Patch");
        assert_eq!(add_patch("e", ""), "*** Begin Patch\n*** Add File: e\n*** End Patch");
        assert_eq!(patch_call("*** Begin Patch\n*** Update File: a\n*** Move to: b\n@@\n-x\n+y\n*** End Patch"), None);
    }

    #[test]
    fn a_rollout_tells_when_codex_got_a_message() {
        let said = |time: Value| json!({"timestamp": time, "type": "response_item", "payload": {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "go on"}]}}).to_string();
        let (transcript, _) = read_rollout(&[said(json!("1970-01-01T00:00:00.030Z")), said(Value::Null)].join("\n"));
        assert_eq!((transcript.items.len(), transcript.recorded_at), (2, std::collections::HashMap::from([("m1".to_owned(), 30)])));
    }

    #[test]
    fn shell_words_and_tool_names_are_made_safe() {
        assert_eq!(shell_word("src/a-b.rs"), "src/a-b.rs");
        assert_eq!(shell_word("my file's.txt"), r"'my file'\''s.txt'");
        assert_eq!(shell_word(""), "''");
        assert_eq!(tool_name("server.tool name"), "server_tool_name");
        assert_eq!(tool_name(""), "tool");
        assert_eq!(call_id("toolu_01"), "call_toolu_01");
        assert_eq!(call_id("call_x"), "call_x");
        assert!(call_id(&"z".repeat(80)).len() <= 64);
    }

    #[test]
    fn codex_shell_tools_of_older_versions_read_as_shell() {
        assert_eq!(function_call("shell", json!({"command": ["bash", "-lc", "ls -la"], "workdir": "/w"})), ("Shell".into(), json!({"command": "ls -la", "cwd": "/w"})));
        assert_eq!(function_call("shell", json!({"command": ["ls", "-la"]})), ("Shell".into(), json!({"command": "ls -la"})));
        assert_eq!(function_call("shell_command", json!({"command": "pwd"})), ("Shell".into(), json!({"command": "pwd"})));
        assert_eq!(function_call("update_plan", json!({"plan": []})), ("update_plan".into(), json!({"plan": []})));
    }
}
