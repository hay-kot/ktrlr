//! What the transcript writers of the agents share (`AgentAdapter::write_history`): the items of a conversation as a
//! flat list of steps with every tool call paired to its result, tool ids the agents' APIs accept, tool names and
//! arguments in the target agent's shape, and a write that never leaves a half-written transcript where an agent
//! looks for one.
//!
//! The rules follow what the agents accepted when a conversation was rewritten by hand (`.hive/design-docs/2026-12-09-agent-switch.html`):
//! thinking never carries over (claude signs it and codex encrypts it), a tool call without a result breaks a resume,
//! and a tool id outside `^[a-zA-Z0-9_-]+$` or past 64 characters is refused by the API.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use ktrlr_ops::agent::conversation::{Item, ItemKind, ToolKind, ToolStatus};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::Agent;

/// The result text of a call the source agent never got an answer for. The target needs one for every call.
pub(super) const NO_RESULT: &str = "(no result recorded)";

/// The result text of a call the person declined, when the agent kept no words for it.
const DECLINED: &str = "(the person declined this tool call)";

/// One message or tool exchange of the conversation, in order.
#[derive(Debug, PartialEq)]
pub(super) enum Step {
    User(String),
    Assistant(String),
    Call(Call),
    Result(Outcome),
}

/// A tool call as the source agent made it, under an id the target accepts.
#[derive(Debug, PartialEq)]
pub(super) struct Call {
    pub id: String,
    pub kind: Option<ToolKind>,
    pub name: String,
    pub input: Value,
}

/// What a call answered. Every `Call` is followed by exactly one of these with the same id.
#[derive(Debug, PartialEq)]
pub(super) struct Outcome {
    pub id: String,
    pub text: String,
    pub error: bool,
}

/// The steps of `items` that an agent's transcript holds. Thinking, notices, harness events and a subagent's own
/// steps are left out, and so are the calls a tool made: only that tool saw their results. A tool item is a call and its result, and a call with no output gets `NO_RESULT`.
pub(super) fn steps(items: &[Item]) -> Vec<Step> {
    let mut steps = Vec::new();
    for item in items.iter().filter(|i| i.parent.is_none() && i.tool.as_ref().is_none_or(|t| t.nested_in.is_none())) {
        match item.kind {
            ItemKind::User if !item.text.trim().is_empty() => steps.push(Step::User(item.text.clone())),
            ItemKind::Assistant if !item.text.trim().is_empty() => steps.push(Step::Assistant(item.text.clone())),
            ItemKind::Tool => {
                let Some(tool) = &item.tool else { continue };
                let id = portable_id(&item.id);
                let kind = tool.kind.or_else(|| kind_by_name(&tool.name));
                steps.push(Step::Call(Call { id: id.clone(), kind, name: tool.name.clone(), input: tool.input.clone() }));
                let error = matches!(tool.status, ToolStatus::Failed | ToolStatus::Denied);
                let text = match (tool.output.trim().is_empty(), tool.status) {
                    (false, _) => tool.output.clone(),
                    (true, ToolStatus::Denied) => DECLINED.to_owned(),
                    (true, _) => NO_RESULT.to_owned(),
                };
                steps.push(Step::Result(Outcome { id, text, error }));
            }
            _ => {}
        }
    }
    steps
}

/// A tool's kind from its name, for an item whose kind nobody set. Claude's and pi's names do not overlap.
fn kind_by_name(name: &str) -> Option<ToolKind> {
    [Agent::Claude, Agent::Pi].into_iter().find_map(|agent| agent.adapter().tool_kind(name))
}

/// `id` as a tool id every agent's API takes: letters, digits, `_` and `-`, at most 64 characters. An id that fits
/// stays as it is, so a claude id survives a round trip. Any other id (pi's `call_x|fc_y`, a long one) becomes
/// `call_` and a hash of the whole id, never a cut of it, so two ids that differ only in their tails stay apart.
pub(super) fn portable_id(id: &str) -> String {
    let fits = !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if fits {
        return id.to_owned();
    }
    format!("call_{}", short_hash(id))
}

/// 24 hex digits that stand for `text`.
pub(super) fn short_hash(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().take(12).map(|b| format!("{b:02x}")).collect()
}

/// A tool's input as a JSON object: both agents refuse any other shape. A value that is not one goes under `input`.
pub(super) fn object(input: &Value) -> Map<String, Value> {
    match input {
        Value::Object(map) => map.clone(),
        Value::Null => Map::new(),
        other => Map::from_iter([("input".to_owned(), other.clone())]),
    }
}

/// The first of `keys` that `input` holds as text.
pub(super) fn text_field<'a>(input: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| input.get(*key).and_then(Value::as_str))
}

/// The edits of an edit call in either agent's shape: claude's `old_string` and `new_string`, claude's `MultiEdit` and
/// pi's `edits` list of `oldText` and `newText`.
pub(super) fn edits(input: &Map<String, Value>) -> Vec<(String, String)> {
    let pair = |edit: &Value| Some((text_field(edit.as_object()?, &["old_string", "oldText"])?.to_owned(), text_field(edit.as_object()?, &["new_string", "newText"])?.to_owned()));
    if let Some(list) = input.get("edits").and_then(Value::as_array) {
        return list.iter().filter_map(pair).collect();
    }
    pair(&Value::Object(input.clone())).into_iter().collect()
}

/// `path` under `cwd` when it is relative: claude takes absolute file paths only.
///
/// Both paths come from the agent's machine, which can run another OS than this daemon, so this reads them as text
/// instead of with `Path`, and joins with the separator `cwd` already uses.
pub(super) fn absolute(path: &str, cwd: &str) -> String {
    let drive = |p: &str| p.as_bytes().get(1) == Some(&b':') && p.as_bytes()[0].is_ascii_alphabetic();
    if path.starts_with(['/', '\\']) || drive(path) {
        return path.to_owned();
    }
    let separator = if cwd.contains('/') || !cwd.contains('\\') { '/' } else { '\\' };
    format!("{}{separator}{path}", cwd.trim_end_matches(['/', '\\']))
}

/// The keys of `input` that `keep` names, in a new object.
pub(super) fn pick(input: &Map<String, Value>, keep: &[&str]) -> Map<String, Value> {
    keep.iter().filter_map(|key| input.get(*key).map(|v| ((*key).to_owned(), v.clone()))).collect()
}

/// `ms` since the epoch as the ISO time both agents write (`2026-12-09T20:59:32.810Z`).
pub(super) fn iso(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms).map_or_else(|_| "1970-01-01T00:00:00.000Z".to_owned(), |t| t.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
}

/// `len` random bytes as hex.
pub(super) fn random_hex(len: usize) -> String {
    let mut bytes = vec![0u8; len];
    getrandom::fill(&mut bytes).expect("the OS random source is available");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A version 7 UUID, which pi names its sessions by: its first 48 bits are the time, so the ids sort by age.
pub(super) fn uuid_v7(ms: i64) -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the OS random source is available");
    bytes[..6].copy_from_slice(&ms.to_be_bytes()[2..]);
    bytes[6] = (bytes[6] & 0x0f) | 0x70;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

/// Writes `records`, one JSON object per line, as `folder/name`. The file is written beside it first, flushed to disk,
/// read back and parsed line by line, and only then renamed into place, so an agent that looks for the conversation
/// never meets a partial one. A failure removes the temporary file. A file already at `name` is never replaced.
pub(super) fn write_atomically(folder: &Path, name: &str, records: &[Value]) -> Result<PathBuf, String> {
    std::fs::create_dir_all(folder).map_err(|e| format!("cannot make {}: {e}", folder.display()))?;
    let target = folder.join(name);
    let temporary = folder.join(format!("{name}.{}.tmp", random_hex(4)));
    let written = write_and_verify(&temporary, records).and_then(|()| {
        if target.exists() {
            return Err(format!("{} already exists", target.display()));
        }
        std::fs::rename(&temporary, &target).map_err(|e| format!("cannot move {} into place: {e}", temporary.display()))
    });
    if let Err(e) = written {
        let _ = std::fs::remove_file(&temporary);
        return Err(e);
    }
    Ok(target)
}

fn write_and_verify(path: &Path, records: &[Value]) -> Result<(), String> {
    let failed = |what: &str, e: &dyn std::fmt::Display| format!("cannot {what} {}: {e}", path.display());
    let mut file = std::fs::File::create(path).map_err(|e| failed("create", &e))?;
    let mut body = String::new();
    for record in records {
        body.push_str(&serde_json::to_string(record).map_err(|e| failed("encode", &e))?);
        body.push('\n');
    }
    file.write_all(body.as_bytes()).map_err(|e| failed("write", &e))?;
    file.sync_all().map_err(|e| failed("flush", &e))?;
    drop(file);
    let read = std::fs::read_to_string(path).map_err(|e| failed("read back", &e))?;
    let lines: Vec<&str> = read.lines().collect();
    if lines.len() != records.len() || lines.iter().any(|line| serde_json::from_str::<Value>(line).is_err()) {
        return Err(format!("{} does not read back as the {} records written", path.display(), records.len()));
    }
    Ok(())
}

/// A tool result's text as the content blocks both agents take.
pub(super) fn text_blocks(text: &str) -> Value {
    json!([{ "type": "text", "text": text }])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::adapter::item;
    use ktrlr_ops::agent::conversation::ToolCall;

    fn tool(id: &str, name: &str, input: Value, output: &str, status: ToolStatus) -> Item {
        Item { tool: Some(ToolCall { name: name.into(), input, output: output.into(), status, ..ToolCall::default() }), ..item(id, ItemKind::Tool) }
    }

    #[test]
    fn a_tool_id_that_fits_stays_and_any_other_becomes_a_hash_of_the_whole_id() {
        assert_eq!(portable_id("toolu_01AbC-9_x"), "toolu_01AbC-9_x");
        let pipe = portable_id("call_x|fc_y");
        assert!(pipe.starts_with("call_") && pipe.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'), "{pipe}");
        assert_eq!(pipe, portable_id("call_x|fc_y"), "the same id gives the same answer");
        assert_ne!(pipe, portable_id("call_x|fc_z"));
        let long_a = format!("{}a", "x".repeat(64));
        let long_b = format!("{}b", "x".repeat(64));
        assert!(portable_id(&long_a).len() <= 64);
        assert_ne!(portable_id(&long_a), portable_id(&long_b), "a cut of the tail would make these one id");
        assert_eq!(portable_id(&"y".repeat(64)), "y".repeat(64), "64 characters is allowed");
        assert!(portable_id("").starts_with("call_"));
    }

    #[test]
    fn an_input_that_is_not_an_object_goes_under_a_key() {
        assert_eq!(object(&json!({"a": 1})), json!({"a": 1}).as_object().unwrap().clone());
        assert_eq!(Value::Object(object(&json!("ls"))), json!({"input": "ls"}));
        assert_eq!(Value::Object(object(&json!([1]))), json!({"input": [1]}));
        assert_eq!(Value::Object(object(&Value::Null)), json!({}));
    }

    #[test]
    fn a_relative_path_joins_the_working_folder_with_its_own_separator_on_any_daemon_os() {
        assert_eq!(absolute("src/a.rs", "/work/repo"), "/work/repo/src/a.rs");
        assert_eq!(absolute("src/a.rs", "/work/repo/"), "/work/repo/src/a.rs");
        assert_eq!(absolute("src\\a.rs", "C:\\work\\repo"), "C:\\work\\repo\\src\\a.rs");
        assert_eq!(absolute("/etc/hosts", "/work/repo"), "/etc/hosts");
        assert_eq!(absolute("D:\\x.txt", "C:\\work"), "D:\\x.txt");
        assert_eq!(absolute("\\\\server\\share\\x", "C:\\work"), "\\\\server\\share\\x");
    }

    #[test]
    fn edits_read_both_agents_shapes() {
        let claude = json!({"file_path": "/a", "old_string": "x", "new_string": "y"});
        let pi = json!({"path": "/a", "edits": [{"oldText": "x", "newText": "y"}, {"oldText": "p", "newText": "q"}]});
        assert_eq!(edits(claude.as_object().unwrap()), [("x".to_owned(), "y".to_owned())]);
        assert_eq!(edits(pi.as_object().unwrap()), [("x".to_owned(), "y".to_owned()), ("p".to_owned(), "q".to_owned())]);
    }

    #[test]
    fn the_steps_skip_thinking_notices_events_and_subagent_items_and_pair_every_call_with_a_result() {
        let items = vec![
            Item { text: "ask".into(), ..item("u1", ItemKind::User) },
            Item { text: "hmm".into(), ..item("t1", ItemKind::Thinking) },
            Item { text: "restarted".into(), ..item("n1", ItemKind::Notice) },
            Item { text: "task ended".into(), ..item("e1", ItemKind::Event) },
            Item { text: "   ".into(), ..item("a0", ItemKind::Assistant) },
            tool("c1", "Bash", json!({"command": "ls"}), "a.txt", ToolStatus::Done),
            Item { parent: Some("c1".into()), text: "inside".into(), ..item("s1", ItemKind::Assistant) },
            tool("c2", "Read", json!({"file_path": "/a"}), "", ToolStatus::Running),
            tool("c3", "Bash", json!({"command": "false"}), "boom", ToolStatus::Failed),
            tool("c4", "Bash", json!({"command": "rm"}), "", ToolStatus::Denied),
            Item { text: "done".into(), ..item("a1", ItemKind::Assistant) },
        ];
        let steps = steps(&items);
        let shown: Vec<String> = steps
            .iter()
            .map(|s| match s {
                Step::User(t) => format!("user {t}"),
                Step::Assistant(t) => format!("assistant {t}"),
                Step::Call(c) => format!("call {} {:?}", c.id, c.kind),
                Step::Result(o) => format!("result {} {} {}", o.id, o.error, o.text),
            })
            .collect();
        assert_eq!(
            shown,
            [
                "user ask",
                "call c1 Some(Shell)",
                "result c1 false a.txt",
                "call c2 Some(Read)",
                &format!("result c2 false {NO_RESULT}"),
                "call c3 Some(Shell)",
                "result c3 true boom",
                "call c4 Some(Shell)",
                &format!("result c4 true {DECLINED}"),
                "assistant done",
            ]
        );
    }

    #[test]
    fn a_write_leaves_the_file_and_no_temporary_one() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("deep/er");
        let path = write_atomically(&folder, "a.jsonl", &[json!({"n": 1}), json!({"n": 2})]).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"n\":1}\n{\"n\":2}\n");
        let names: Vec<_> = std::fs::read_dir(&folder).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["a.jsonl"]);
    }

    #[test]
    fn a_failed_write_removes_its_temporary_file_and_never_replaces_a_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("a.jsonl");
        std::fs::write(&existing, "old\n").unwrap();
        let error = write_atomically(dir.path(), "a.jsonl", &[json!({"n": 1})]).unwrap_err();
        assert!(error.contains("already exists"), "{error}");
        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "old\n");
        let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["a.jsonl"], "no temporary file is left");
    }

    #[test]
    fn a_uuid_v7_has_the_version_the_variant_and_the_time() {
        let id = uuid_v7(0x0123_4567_89ab);
        assert!(id.starts_with("01234567-89ab-7"), "{id}");
        assert!(matches!(id.as_bytes()[19], b'8' | b'9' | b'a' | b'b'), "{id}");
        assert_eq!(iso(1_796_849_972_810), "2026-12-09T20:59:32.810Z");
    }
}

#[cfg(test)]
mod round_trip {
    use super::*;
    use crate::conversation::adapter::{item, set_tool_kind};
    use crate::conversation::{claude, pi};
    use ktrlr_ops::agent::conversation::ToolCall;

    const CWD: &str = "/work/repo";

    fn tool(id: &str, name: &str, input: Value, output: &str, status: ToolStatus) -> Item {
        Item { tool: Some(ToolCall { name: name.into(), input, output: output.into(), status, ..ToolCall::default() }), ..item(id, ItemKind::Tool) }
    }

    /// A conversation as claude's reader gives it, with content made up for the test.
    fn conversation() -> Vec<Item> {
        vec![
            Item { text: "Write the codeword MANGO-7 to notes.txt".into(), ..item("u1", ItemKind::User) },
            Item { text: "The plan is to write the file".into(), ..item("t1", ItemKind::Thinking) },
            Item { text: "Writing it now.".into(), ..item("a1", ItemKind::Assistant) },
            tool("toolu_w", "Write", json!({"file_path": "/work/repo/notes.txt", "content": "MANGO-7"}), "File created", ToolStatus::Done),
            tool("toolu_r", "Read", json!({"file_path": "/work/repo/notes.txt"}), "1\tMANGO-7", ToolStatus::Done),
            tool("toolu_e", "Edit", json!({"file_path": "/work/repo/notes.txt", "old_string": "MANGO-7", "new_string": "MANGO-8"}), "edited", ToolStatus::Done),
            tool("toolu_b", "Bash", json!({"command": "cat notes.txt"}), "MANGO-8", ToolStatus::Done),
            tool("toolu_f", "Bash", json!({"command": "false"}), "exit 1", ToolStatus::Failed),
            Item { text: "restarted".into(), ..item("n1", ItemKind::Notice) },
            Item { text: "Done: the file holds MANGO-8.".into(), ..item("a2", ItemKind::Assistant) },
            Item { text: "Is that all?".into(), ..item("u2", ItemKind::User) },
            Item { text: "Yes.".into(), ..item("a3", ItemKind::Assistant) },
        ]
    }

    /// What a conversation says, without ids or times: kind, text, and for a tool its kind, id, input, output and outcome.
    fn shown(items: &[Item]) -> Vec<String> {
        items
            .iter()
            .map(|i| match &i.tool {
                Some(t) => format!("tool {:?} {} {} {} {:?}", t.kind, i.id, t.input, t.output, t.status),
                None => format!("{:?} {}", i.kind, i.text),
            })
            .collect()
    }

    fn expected() -> Vec<String> {
        let mut kept: Vec<Item> = conversation().into_iter().filter(|i| !matches!(i.kind, ItemKind::Thinking | ItemKind::Notice)).collect();
        for tool in kept.iter_mut().filter_map(|i| i.tool.as_mut()) {
            tool.kind = kind_by_name(&tool.name);
        }
        shown(&kept)
    }

    fn write_claude(items: &[Item], folder: &Path) -> (String, String) {
        let id = claude::write_transcript(folder, CWD, items).unwrap();
        let text = std::fs::read_to_string(folder.join(format!("{id}.jsonl"))).unwrap();
        (id, text)
    }

    fn write_pi(items: &[Item], folder: &Path) -> (String, String) {
        let id = pi::write_transcript(folder, CWD, items, None, Agent::Claude).unwrap();
        let file = std::fs::read_dir(folder).unwrap().map(|e| e.unwrap().path()).find(|p| p.to_string_lossy().ends_with(&format!("_{id}.jsonl"))).expect("a file named for the id");
        (id, std::fs::read_to_string(file).unwrap())
    }

    #[test]
    fn a_pi_session_resumes_on_pis_own_model_when_one_is_known_and_names_none_otherwise() {
        let records = |text: &str| text.lines().map(|l| serde_json::from_str::<Value>(l).unwrap()).collect::<Vec<_>>();
        let assistants = |all: &[Value]| all.iter().filter(|r| r["message"]["role"] == "assistant").cloned().collect::<Vec<_>>();
        let dir = tempfile::tempdir().unwrap();
        let id = pi::write_transcript(dir.path(), CWD, &conversation(), Some(("openai-codex".into(), "gpt-5.6-luna".into())), Agent::Claude).unwrap();
        let file = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().path()).find(|p| p.to_string_lossy().ends_with(&format!("_{id}.jsonl"))).unwrap();
        let all = records(&std::fs::read_to_string(file).unwrap());
        let last = all.last().unwrap();
        assert_eq!((last["type"].as_str(), last["provider"].as_str(), last["modelId"].as_str()), (Some("model_change"), Some("openai-codex"), Some("gpt-5.6-luna")));
        assert_eq!(last["parentId"], all[all.len() - 2]["id"], "the model change closes the branch");
        assert!(assistants(&all).iter().all(|m| m["message"]["provider"] == "anthropic"), "carried turns still read as foreign to pi");

        let plain = tempfile::tempdir().unwrap();
        let (_, text) = write_pi(&conversation(), plain.path());
        let all = records(&text);
        assert!(all.iter().all(|r| r["type"] != "model_change"));
        assert!(!assistants(&all).is_empty() && assistants(&all).iter().all(|m| m["message"].get("provider").is_none() && m["message"].get("model").is_none()), "no label pi would try to resume on");
    }

    fn claude_items(text: &str) -> Vec<Item> {
        let mut items = claude::load(text).items;
        items.iter_mut().for_each(|i| set_tool_kind(&claude::Adapter, i));
        items
    }

    fn pi_items(text: &str) -> Vec<Item> {
        let mut items = pi::load(text).items;
        items.iter_mut().for_each(|i| set_tool_kind(&pi::Adapter, i));
        items
    }

    fn lines(text: &str) -> Vec<Value> {
        text.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    #[test]
    fn a_claude_transcript_reads_back_as_the_same_conversation_without_the_thinking_and_the_notice() {
        let dir = tempfile::tempdir().unwrap();
        let (id, text) = write_claude(&conversation(), dir.path());
        assert_eq!(shown(&claude_items(&text)), expected());
        assert!(!text.contains("thinking") && !text.contains("restarted"));
        let records = lines(&text);
        assert!(records.iter().all(|r| r["sessionId"] == id.as_str() && r["cwd"] == CWD && r["isSidechain"] == false && r["version"].is_string() && r["timestamp"].is_string()));
        assert_eq!(records[0]["parentUuid"], Value::Null);
        for pair in records.windows(2) {
            assert_eq!(pair[1]["parentUuid"], pair[0]["uuid"], "the chain is unbroken");
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "only the transcript is left in the folder");
    }

    #[test]
    fn a_claude_tool_result_is_a_user_record_that_names_its_call() {
        let dir = tempfile::tempdir().unwrap();
        let (_, text) = write_claude(&conversation(), dir.path());
        let records = lines(&text);
        let failed = records.iter().find(|r| r["message"]["content"][0]["tool_use_id"] == "toolu_f").unwrap();
        assert_eq!((failed["type"].as_str(), failed["message"]["role"].as_str(), failed["message"]["content"][0]["is_error"].as_bool()), (Some("user"), Some("user"), Some(true)));
        let call = records.iter().position(|r| r["message"]["content"][0]["id"] == "toolu_f").unwrap();
        assert_eq!(records[call + 1]["uuid"], failed["uuid"], "the result follows its call");
    }

    #[test]
    fn a_pi_session_reads_back_as_the_same_conversation_in_pis_tool_names_and_shapes() {
        let dir = tempfile::tempdir().unwrap();
        let (id, text) = write_pi(&conversation(), dir.path());
        let items = pi_items(&text);
        let tools: Vec<(&str, Option<ToolKind>, Value)> = items.iter().filter_map(|i| i.tool.as_ref()).map(|t| (t.name.as_str(), t.kind, t.input.clone())).collect();
        assert_eq!(
            tools,
            [
                ("write", Some(ToolKind::Write), json!({"path": "/work/repo/notes.txt", "content": "MANGO-7"})),
                ("read", Some(ToolKind::Read), json!({"path": "/work/repo/notes.txt"})),
                ("edit", Some(ToolKind::Edit), json!({"path": "/work/repo/notes.txt", "edits": [{"oldText": "MANGO-7", "newText": "MANGO-8"}]})),
                ("bash", Some(ToolKind::Shell), json!({"command": "cat notes.txt"})),
                ("bash", Some(ToolKind::Shell), json!({"command": "false"})),
            ]
        );
        let texts: Vec<_> = items.iter().filter(|i| i.tool.is_none()).map(|i| (i.kind, i.text.as_str())).collect();
        assert_eq!(
            texts,
            [
                (ItemKind::User, "Write the codeword MANGO-7 to notes.txt"),
                (ItemKind::Assistant, "Writing it now."),
                (ItemKind::Assistant, "Done: the file holds MANGO-8."),
                (ItemKind::User, "Is that all?"),
                (ItemKind::Assistant, "Yes.")
            ]
        );
        let outputs: Vec<_> = items.iter().filter_map(|i| i.tool.as_ref()).map(|t| (t.output.as_str(), t.status)).collect();
        assert_eq!(outputs, [("File created", ToolStatus::Done), ("1\tMANGO-7", ToolStatus::Done), ("edited", ToolStatus::Done), ("MANGO-8", ToolStatus::Done), ("exit 1", ToolStatus::Failed)]);

        let records = lines(&text);
        assert_eq!((records[0]["type"].as_str(), records[0]["version"].as_u64(), records[0]["id"].as_str(), records[0]["cwd"].as_str()), (Some("session"), Some(3), Some(id.as_str()), Some(CWD)));
        assert_eq!(records[1]["parentId"], Value::Null);
        for pair in records[1..].windows(2) {
            assert_eq!(pair[1]["parentId"], pair[0]["id"], "the entries form one branch");
        }
        let stamps: Vec<u64> = records[1..].iter().map(|r| r["message"]["timestamp"].as_u64().unwrap()).collect();
        assert!(stamps.windows(2).all(|w| w[0] < w[1]), "pi names an item by its message's time, so each message needs its own: {stamps:?}");
        let call = records.iter().find(|r| r["message"]["content"][1]["id"] == "toolu_w").unwrap();
        assert_eq!((call["message"]["role"].as_str(), call["message"]["stopReason"].as_str()), (Some("assistant"), Some("toolUse")));
        assert_eq!(call["message"]["content"][0]["type"], "text", "the assistant's words and its call are one message");
        assert!(text.contains(r#""toolName":"write""#) && !text.contains("thinking"));
    }

    #[test]
    fn claude_to_pi_to_claude_keeps_every_call_and_its_result() {
        let (a, b, c) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let (_, claude_text) = write_claude(&conversation(), a.path());
        let first = claude_items(&claude_text);
        let (_, pi_text) = write_pi(&first, b.path());
        let second = pi_items(&pi_text);
        let (_, again) = write_claude(&second, c.path());
        let third = claude_items(&again);
        assert_eq!(shown(&third), expected(), "what went round is what came back");
        assert_eq!(third.iter().filter(|i| i.tool.is_some()).count(), 5);
    }

    #[test]
    fn a_listing_has_no_pattern_so_it_keeps_its_own_name() {
        let mut listing = tool("c1", "ls", json!({"path": "src"}), "a.rs", ToolStatus::Done);
        set_tool_kind(&pi::Adapter, &mut listing);
        let items = [Item { text: "look".into(), ..item("u", ItemKind::User) }, listing];
        let call = |items: Vec<Item>| items.into_iter().find_map(|i| i.tool).map(|t| (t.name, t.input));
        let expected = Some(("ls".to_owned(), json!({"path": "src"})));
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        assert_eq!(call(claude_items(&write_claude(&items, a.path()).1)), expected, "claude");
        assert_eq!(call(pi_items(&write_pi(&items, b.path()).1)), expected, "pi");
    }

    #[test]
    fn an_edit_with_several_changes_goes_to_claude_as_a_multi_edit_and_a_relative_path_gets_the_working_folder() {
        let items = vec![
            Item { text: "edit it".into(), ..item("u", ItemKind::User) },
            tool("c1", "edit", json!({"path": "src/a.rs", "edits": [{"oldText": "a", "newText": "b"}, {"oldText": "c", "newText": "d"}]}), "ok", ToolStatus::Done),
            tool("c2", "read", json!({"path": "src/a.rs", "offset": 3}), "text", ToolStatus::Done),
        ];
        let dir = tempfile::tempdir().unwrap();
        let (_, text) = write_claude(&items, dir.path());
        let calls: Vec<Value> = lines(&text).iter().filter(|r| r["type"] == "assistant").map(|r| r["message"]["content"][0].clone()).collect();
        assert_eq!(calls[0]["name"], "MultiEdit");
        assert_eq!(calls[0]["input"], json!({"file_path": "/work/repo/src/a.rs", "edits": [{"old_string": "a", "new_string": "b"}, {"old_string": "c", "new_string": "d"}]}));
        assert_eq!((calls[1]["name"].as_str(), calls[1]["input"].clone()), (Some("Read"), json!({"file_path": "/work/repo/src/a.rs", "offset": 3})));
    }

    #[test]
    fn ids_pipes_and_long_ones_are_made_portable_and_the_same_on_the_call_and_its_result() {
        let long = format!("call_{}", "z".repeat(80));
        let items = vec![
            Item { text: "go".into(), ..item("u", ItemKind::User) },
            tool("call_x|fc_y", "bash", json!({"command": "ls"}), "a", ToolStatus::Done),
            tool(&long, "bash", json!({"command": "pwd"}), "b", ToolStatus::Done),
            tool(&format!("{long}2"), "bash", json!({"command": "id"}), "c", ToolStatus::Done),
        ];
        for text in [write_claude(&items, tempfile::tempdir().unwrap().path()).1, write_pi(&items, tempfile::tempdir().unwrap().path()).1] {
            let records = lines(&text);
            let mut calls = Vec::new();
            let mut results = Vec::new();
            for record in &records {
                for block in record["message"]["content"].as_array().into_iter().flatten() {
                    if let Some(id) = block["id"].as_str().filter(|_| block["type"] == "tool_use" || block["type"] == "toolCall") {
                        calls.push(id.to_owned());
                    }
                }
                if let Some(id) = record["message"]["content"][0]["tool_use_id"].as_str().or(record["message"]["toolCallId"].as_str()) {
                    results.push(id.to_owned());
                }
            }
            assert_eq!(calls, results);
            assert_eq!(calls.len(), 3);
            assert!(calls.iter().all(|id| id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')), "{calls:?}");
            assert_eq!(calls.iter().collect::<std::collections::HashSet<_>>().len(), 3, "no two ids collide: {calls:?}");
        }
    }

    #[test]
    fn a_call_with_no_output_gets_a_result_and_an_input_that_is_no_object_is_wrapped() {
        let items = vec![
            Item { text: "go".into(), ..item("u", ItemKind::User) },
            tool("c1", "Bash", json!("ls -la"), "", ToolStatus::Running),
            tool("c2", "mcp__fs__stat", Value::Null, "", ToolStatus::Running),
        ];
        let dir = tempfile::tempdir().unwrap();
        let (_, text) = write_claude(&items, dir.path());
        let records = lines(&text);
        let uses: Vec<&Value> = records.iter().map(|r| &r["message"]["content"][0]).filter(|b| b["type"] == "tool_use").collect();
        assert_eq!((uses[0]["name"].as_str(), uses[0]["input"].clone()), (Some("Bash"), json!({"input": "ls -la"})), "a shell call with no command keeps what it had, as an object");
        assert_eq!((uses[1]["name"].as_str(), uses[1]["input"].clone()), (Some("mcp__fs__stat"), json!({})));
        let results: Vec<_> = records.iter().map(|r| &r["message"]["content"][0]).filter(|b| b["type"] == "tool_result").map(|b| b["content"].as_str().unwrap()).collect();
        assert_eq!(results, [NO_RESULT, NO_RESULT]);
        let pi_dir = tempfile::tempdir().unwrap();
        let (_, pi_text) = write_pi(&items, pi_dir.path());
        assert_eq!(pi_text.matches(NO_RESULT).count(), 2);
        assert!(pi_text.contains(r#""arguments":{"input":"ls -la"}"#) && pi_text.contains(r#""arguments":{}"#));
    }

    #[test]
    fn a_writer_fails_without_leaving_a_file_when_the_folder_cannot_be_made() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("file");
        std::fs::write(&blocker, "x").unwrap();
        let error = claude::write_transcript(&blocker.join("projects"), CWD, &conversation()).unwrap_err();
        assert!(error.contains("cannot make"), "{error}");
        assert!(pi::write_transcript(&blocker.join("sessions"), CWD, &conversation(), None, Agent::Claude).is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
