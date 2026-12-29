//! pi's structured mode: `pi --mode rpc`. JSONL commands go in on stdin; responses and session events come out on
//! stdout (`docs/rpc.md`, `docs/json.md` in pi's package). Tested against pi 1.7.0; records this does not read are
//! skipped, so a newer pi degrades to fewer items.
//!
//! pi runs tools without asking (`docs/security.md`), so a pi conversation has no approvals. Its extensions' `select`,
//! `confirm`, `input` and `editor` dialogs (`docs/rpc-extension-ui.md`) show as the question card, as an `ask_person` tool
//! item. Their notices are notice items, and their status texts and widgets go in the view (`ui`).

pub(super) mod shells;
mod subagents;
mod ui;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ::workspaces::driver::{self, Conversation, Driver};
use ktrlr_ops::agent::conversation::{BackgroundTask, CommandChoice, EventKind, HarnessEvent, ImageRef, Item, ItemKind, ModelChoice, QUESTION_TOOL, Steer, ToolCall, ToolKind, ToolStatus};
use ktrlr_proto::RpcError;
use serde_json::{Value, json};

use super::adapter::{self, AgentAdapter, Fold as FoldApi, MAX_OUTPUT, clip, item, settle};
use super::attachments::Attachments;
use super::history::{Scope, Summary};
use super::store::{HistoryMeta, TranscriptStore};
use super::{Agent, Inner, ModelNews, Settings, Signal, Slot, Transcript, skills};
pub(super) use subagents::{background, transcript};

/// The flag that puts pi in its structured mode.
pub(crate) const STRUCTURED_FLAGS: &str = "--mode rpc";

/// The longest tool output an item keeps, as for claude.

/// The line that runs `agent` (the session's pi command) in structured mode on conversation `id`. pi opens the
/// folder's session with that id, or creates it, so a fresh start and a resume are the same line.
pub(crate) fn line(agent: &str, id: &str) -> String {
    super::built_line(driver(), agent, Conversation::Resume(id), &super::words(STRUCTURED_FLAGS))
}

fn driver() -> &'static Driver {
    driver::built_in("pi").expect("the pi driver ships")
}

/// The model and thinking level a pi command line starts with.
pub(crate) fn command_choice(command: &str) -> (Option<String>, Option<String>) {
    (super::flag_value(command, &["--model"]), super::flag_value(command, &["--thinking"]))
}

/// `command` with `--model` and `--thinking` set to the given values; a missing one leaves the command's own.
pub(crate) fn with_choice(command: &str, model: Option<&str>, effort: Option<&str>) -> String {
    super::with_flag_values(command, &[("--model", &["--model"], model), ("--thinking", &["--thinking"], effort)])
}

/// The model (`provider/id`) and thinking level a session file last set: pi writes an entry for each change.
pub(crate) fn session_choice(text: &str) -> (Option<String>, Option<String>) {
    let entries: Vec<Value> = text.lines().filter_map(|line| serde_json::from_str(line).ok()).collect();
    let model = entries.iter().rev().find(|e| e["type"] == "model_change").and_then(|e| Some(format!("{}/{}", e["provider"].as_str()?, e["modelId"].as_str()?)));
    let level = entries.iter().rev().find(|e| e["type"] == "thinking_level_change").and_then(|e| e["thinkingLevel"].as_str().map(str::to_owned));
    (model, level)
}

const THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

/// The thinking levels pi takes for `model`, from pi's own rule: a model that does not reason has only `off`, and
/// `xhigh` and `max` need an entry in the model's `thinkingLevelMap`.
fn levels_of(model: &Value) -> Vec<String> {
    if model["reasoning"] != true {
        return Vec::new();
    }
    THINKING_LEVELS
        .into_iter()
        .filter(|level| match &model["thinkingLevelMap"][*level] {
            Value::Null if model["thinkingLevelMap"].get(*level).is_some() => false,
            Value::Null => !matches!(*level, "xhigh" | "max"),
            _ => true,
        })
        .map(str::to_owned)
        .collect()
}

fn model_value(model: &Value) -> Option<String> {
    Some(format!("{}/{}", model["provider"].as_str()?, model["id"].as_str()?))
}

/// pi's `get_commands`: extension commands, prompt templates and skills (named `skill:...`), each run as `/name`
/// through `prompt`. pi leaves out its TUI-only built-ins itself.
fn commands_of(data: &Value) -> Vec<CommandChoice> {
    data["commands"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let name = c["name"].as_str()?;
            Some(CommandChoice {
                name: name.to_owned(),
                description: c["description"].as_str().unwrap_or_default().to_owned(),
                hint: None,
                kind: if c["source"] == "skill" { "skill" } else { "command" }.to_owned(),
                insert: format!("/{name}"),
            })
        })
        .collect()
}

fn models_of(data: &Value) -> Vec<ModelChoice> {
    data["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let value = model_value(m)?;
            Some(ModelChoice { label: m["name"].as_str().unwrap_or_else(|| m["id"].as_str().unwrap_or_default()).to_owned(), resolved: None, efforts: levels_of(m), value, runs: None })
        })
        .collect()
}

/// pi's session folder: `PI_CODING_AGENT_SESSION_DIR`, else `sessions` in `PI_CODING_AGENT_DIR` or `~/.pi/agent`.
/// pi's `sessionDir` setting is not read: a session folder moved there is not found, and the view starts empty.
pub(crate) fn sessions_dir_from_env() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("PI_CODING_AGENT_SESSION_DIR").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    Some(agent_dir_from_env()?.join("sessions"))
}

fn sessions_dir(inner: &Inner) -> Option<PathBuf> {
    inner.options.pi_sessions_dir.clone().or_else(sessions_dir_from_env)
}

/// pi's own folder: `PI_CODING_AGENT_DIR`, else `~/.pi/agent`.
fn agent_dir_from_env() -> Option<PathBuf> {
    std::env::var_os("PI_CODING_AGENT_DIR").filter(|d| !d.is_empty()).map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".pi/agent")))
}

/// pi's own folder for this daemon. A daemon given its sessions folder reads pi's settings beside it, never the real
/// `~/.pi/agent`: a test daemon must not depend on the default model of the machine that runs it.
pub(crate) fn agent_dir(inner: &Inner) -> Option<PathBuf> {
    match &inner.options.pi_sessions_dir {
        Some(sessions) => sessions.parent().map(Path::to_owned),
        None => agent_dir_from_env(),
    }
}

/// The model pi starts with on this machine: `defaultProvider` and `defaultModel` in its `settings.json`.
fn configured_model(agent_dir: &Path) -> Option<(String, String)> {
    let settings: Value = serde_json::from_str(&std::fs::read_to_string(agent_dir.join("settings.json")).ok()?).ok()?;
    Some((settings["defaultProvider"].as_str()?.to_owned(), settings["defaultModel"].as_str()?.to_owned()))
}

/// pi's folder name for a working folder's sessions: the path without its leading separator, with `/`, `\` and `:`
/// as `-`, between `--` and `--`.
fn cwd_dir_name(cwd: &str) -> String {
    let path: String = cwd.trim_start_matches(['/', '\\']).chars().map(|c| if matches!(c, '/' | '\\' | ':') { '-' } else { c }).collect();
    format!("--{path}--")
}

fn cwd_dirs(sessions: &Path, cwd: &str) -> Vec<PathBuf> {
    // pi names the folder after the real path (/tmp is /private/tmp on macOS); the session's path may be either.
    let mut names = vec![cwd_dir_name(cwd)];
    if let Ok(real) = dunce::canonicalize(cwd) {
        names.push(cwd_dir_name(&real.to_string_lossy()));
    }
    names.dedup();
    names.into_iter().map(|name| sessions.join(name)).collect()
}

/// The id a session file `<timestamp>_<id>.jsonl` belongs to.
fn file_id(path: &Path) -> Option<&str> {
    if path.extension()? != "jsonl" {
        return None;
    }
    path.file_stem()?.to_str()?.split_once('_').map(|(_, id)| id)
}

/// The folder pi files sessions under for working folder `cwd`. pi names it after the real path.
fn session_folder(sessions: &Path, cwd: &Path) -> PathBuf {
    let real = dunce::canonicalize(cwd).unwrap_or_else(|_| cwd.to_owned());
    sessions.join(cwd_dir_name(&real.to_string_lossy()))
}

/// The session file of conversation `id`: under the working folder's name first, then the one written last in any folder.
fn session_file(sessions: &Path, cwd: &str, id: &str) -> Option<PathBuf> {
    let find = |dir: &Path| std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).find(|p| file_id(p) == Some(id));
    cwd_dirs(sessions, cwd).iter().find_map(|dir| find(dir)).or_else(|| super::store::written_last(std::fs::read_dir(sessions).ok()?.flatten().filter_map(|entry| find(&entry.path()))))
}

/// The newest pi session for `cwd` that changed at or after `since` and is not in `exclude`: the agent of a session
/// started without an id. Older ones belong to whoever used the folder before, which a session on a shared folder must
/// not take over.
fn newest_session(sessions: &Path, cwd: &str, since: std::time::SystemTime, exclude: &[String]) -> Option<String> {
    cwd_dirs(sessions, cwd)
        .iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let id = file_id(&path)?.to_owned();
            Some((entry.metadata().ok()?.modified().ok()?, id))
        })
        .filter(|(modified, _)| *modified >= since)
        .filter(|(_, id)| !exclude.contains(id))
        .max()
        .map(|(_, id)| id)
}

/// pi's sessions under one session folder.
pub(crate) struct Store(pub(crate) PathBuf);

impl TranscriptStore for Store {
    fn has(&self, cwd: Option<&str>, id: &str) -> bool {
        match cwd {
            // pi files a session under its folder's name, and opens one of another folder as a new session (#16).
            Some(cwd) => cwd_dirs(&self.0, cwd).iter().any(|dir| std::fs::read_dir(dir).into_iter().flatten().flatten().any(|e| file_id(&e.path()) == Some(id))),
            None => true,
        }
    }

    fn newest(&self, cwd: &str, since: std::time::SystemTime, exclude: &[String]) -> Option<String> {
        newest_session(&self.0, cwd, since, exclude)
    }

    fn file(&self, cwd: &str, id: &str) -> Option<PathBuf> {
        session_file(&self.0, cwd, id)
    }

    fn folder(&self, cwd: &Path) -> Option<PathBuf> {
        Some(session_folder(&self.0, cwd))
    }

    /// pi runs in the `cwd` of the file's header, not in the folder it was started in: with the old one it would work on the other
    /// checkout's files.
    fn refiled(&self, transcript: Vec<u8>, cwd: &Path) -> Vec<u8> {
        let end = transcript.iter().position(|b| *b == b'\n').unwrap_or(transcript.len());
        let Ok(mut header) = serde_json::from_slice::<Value>(&transcript[..end]) else { return transcript };
        if header["type"] != "session" {
            return transcript;
        }
        let real = dunce::canonicalize(cwd).unwrap_or_else(|_| cwd.to_owned());
        header["cwd"] = Value::String(real.to_string_lossy().into_owned());
        let mut refiled = header.to_string().into_bytes();
        refiled.extend_from_slice(&transcript[end..]);
        refiled
    }

    fn history(&self, cwd: &str, id: &str) -> HistoryMeta {
        let Some(text) = session_file(&self.0, cwd, id).and_then(|file| std::fs::read_to_string(file).ok()) else { return HistoryMeta::default() };
        let (model, effort) = session_choice(&text);
        HistoryMeta { mode: None, model, effort }
    }

    fn lists(&self) -> bool {
        true
    }

    fn candidates(&self, scope: &Scope) -> Vec<PathBuf> {
        let Ok(folders) = std::fs::read_dir(&self.0) else { return Vec::new() };
        folders
            .flatten()
            .filter(|folder| scope.matches_encoded(&folder.file_name().to_string_lossy(), cwd_dir_name))
            .filter_map(|folder| std::fs::read_dir(folder.path()).ok())
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| file_id(path).is_some())
            .collect()
    }

    fn summary(&self, _path: &Path, text: &str, whole: bool) -> Option<Summary> {
        past_summary(text, whole)
    }
}

/// A session's row from its file: the id and folder from the header, a name pi's `session_info` gave it, and the
/// person's messages.
fn past_summary(text: &str, whole: bool) -> Option<Summary> {
    let mut summary = Summary::default();
    let (mut first, mut named, mut turns) = (None, None, 0u32);
    for line in text.lines() {
        let Ok(entry) = serde_json::from_str::<Value>(line) else { continue };
        match entry["type"].as_str() {
            Some("session") if summary.id.is_empty() => {
                summary.id = entry["id"].as_str()?.to_owned();
                summary.folder = entry["cwd"].as_str().map(str::to_owned);
            }
            Some("session_info") => named = entry["name"].as_str().map(str::to_owned).filter(|n| !n.trim().is_empty()).or(named),
            Some("message") if entry["message"]["role"] == "user" => {
                let said = text_of(&entry["message"]["content"]);
                let said = said.trim();
                if said.is_empty() {
                    continue;
                }
                turns += 1;
                first.get_or_insert_with(|| said.to_owned());
            }
            _ => {}
        }
    }
    if summary.id.is_empty() || (turns == 0 && named.is_none()) {
        return None;
    }
    summary.title = super::history::title_of(&named.or(first).unwrap_or_default());
    summary.turns = whole.then_some(turns);
    Some(summary)
}

#[cfg(test)]
pub(super) fn load(text: &str) -> Transcript {
    load_entries(super::store::json_lines(text).0)
}

/// The conversation in a session file: the messages on the branch that ends at the last entry, as items.
///
/// A session file is a tree (`docs/session-format.md`): each entry names its parent, and `/tree` moves to another
/// branch by appending under an earlier entry. The last entry is where pi continues, so its line of parents is what
/// the agent remembers. A move with `/tree` that appended nothing yet still reads as the branch before it.
fn load_entries(entries: Vec<Value>) -> Transcript {
    let mut items = branch_of(entries);
    items.items.iter_mut().for_each(settle);
    // The pi that wrote the file is gone, and its shells with it.
    shells::lose(&mut items);
    items
}

/// As `load_entries`, for a session whose pi still runs: the calls at the end that have no result yet are at work.
fn load_at_work(entries: Vec<Value>) -> Transcript {
    let mut items = branch_of(entries);
    let before = items.items.iter().rposition(|item| item.tool.is_none()).map_or(0, |last| last + 1);
    items.items[..before].iter_mut().for_each(settle);
    items
}

fn branch_of(entries: Vec<Value>) -> Transcript {
    let by_id: std::collections::HashMap<&str, &Value> = entries.iter().filter_map(|e| Some((e["id"].as_str()?, e))).collect();
    let mut branch = Vec::new();
    let mut at = entries.iter().rev().find(|e| e["type"] != "session" && e["id"].is_string());
    while let Some(entry) = at {
        branch.push(entry);
        if branch.len() > entries.len() {
            break; // a parent loop in a damaged file
        }
        at = entry["parentId"].as_str().and_then(|parent| by_id.get(parent).copied());
    }
    let mut items = Transcript::default();
    for entry in branch.iter().rev() {
        match entry["type"].as_str() {
            Some("message") => {
                let message = &entry["message"];
                message_end(&mut items, message, true, false);
                items.recorded_at.extend(user_id(message).filter(|_| message["role"] == "user").zip(message["timestamp"].as_u64()));
            }
            Some("compaction") => drop(compacted(&mut items, entry)),
            Some("custom_message") => {
                background::slash_result(&mut items, entry);
                background::notice(&mut items, entry);
                shells::notice(&mut items, &entry["details"]);
            }
            Some("custom") => drop(shells::notice(&mut items, &entry["data"])),
            _ => {}
        }
    }
    items
}

/// The divider of a compaction, from the `result` of its live record or from its entry in the session file. A daemon that takes a
/// pi over can read both, and the live record has neither the entry's id nor its time, so the summary names the item.
fn compacted(items: &mut Transcript, compaction: &Value) -> Vec<String> {
    let Some(summary) = compaction["summary"].as_str() else { return Vec::new() };
    let id = format!("compacted-{}", super::write::short_hash(&format!("{} {summary}", compaction["tokensBefore"])));
    let event = HarnessEvent { kind: EventKind::Compacted, summary: "Earlier turns were compacted into a summary".to_owned(), failed: false };
    items.entry(&id, || Item { text: summary.to_owned(), event: Some(event), ..new_item(&id, ItemKind::Event) });
    vec![id]
}

/// Item ids. pi's messages carry no id, but every message has a millisecond timestamp, and the live events and the
/// session file carry the same one, so an item keeps its id when a later process reads the file.
fn block_id(message: &Value, index: usize) -> Option<String> {
    Some(format!("m{}:{index}", message["timestamp"].as_u64()?))
}

fn user_id(message: &Value) -> Option<String> {
    Some(format!("u{}", message["timestamp"].as_u64()?))
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => String::new(),
    }
}

fn images_of(items: &mut Transcript, content: &Value) -> Vec<ImageRef> {
    content.as_array().into_iter().flatten().filter_map(|b| items.images.block(b, "Image".to_owned())).collect()
}

fn new_item(id: &str, kind: ItemKind) -> Item {
    Item { tool: (kind == ItemKind::Tool).then(ToolCall::default), ..item(id, kind) }
}

/// Settles one whole message into items. `with_user` keeps the person's messages: the file has them, but live, the
/// runtime already added what the person sent. `aborted` says that a Stop ends the run it is in.
fn message_end(items: &mut Transcript, message: &Value, with_user: bool, aborted: bool) -> Vec<String> {
    match message["role"].as_str().unwrap_or_default() {
        "user" if with_user => {
            let text = text_of(&message["content"]);
            let images = images_of(items, &message["content"]);
            let Some(id) = user_id(message).filter(|_| !text.trim().is_empty() || !images.is_empty()) else { return Vec::new() };
            // A `!command` row is the daemon's own: pi's history keeps the run only as the words that carried it to pi.
            let (runs, text) = match super::shell::read_back_words(&text) {
                Some((runs, words)) => (runs, words.to_owned()),
                None => (Vec::new(), text),
            };
            let mut changed: Vec<String> = runs
                .iter()
                .enumerate()
                .map(|(n, (command, stdout, stderr))| {
                    let row = format!("{id}-shell-{n}");
                    items.entry(&row, || super::shell::history_row(&row, command, stdout, stderr));
                    row
                })
                .collect();
            if text.trim().is_empty() && images.is_empty() {
                return changed;
            }
            if let Some((typed, body)) = skills::pi_message(&text).filter(|_| images.is_empty()) {
                items.entry(&id, || skills::item(&id, &typed, &body));
                changed.push(id);
                return changed;
            }
            let item = items.entry(&id, || new_item(&id, ItemKind::User));
            item.text = text;
            item.images = images;
            changed.push(id);
            changed
        }
        "assistant" => {
            let mut changed = Vec::new();
            for (index, block) in message["content"].as_array().into_iter().flatten().enumerate() {
                match block["type"].as_str().unwrap_or_default() {
                    "text" => {
                        let Some(id) = block_id(message, index) else { continue };
                        let item = items.entry(&id, || new_item(&id, ItemKind::Assistant));
                        item.text = block["text"].as_str().unwrap_or_default().to_owned();
                        item.streaming = false;
                        changed.push(id);
                    }
                    "thinking" => {
                        let text = block["thinking"].as_str().unwrap_or_default();
                        let Some(id) = block_id(message, index) else { continue };
                        if text.trim().is_empty() {
                            continue;
                        }
                        let item = items.entry(&id, || new_item(&id, ItemKind::Thinking));
                        item.text = text.to_owned();
                        item.streaming = false;
                        changed.push(id);
                    }
                    "toolCall" => {
                        let Some(id) = block["id"].as_str() else { continue };
                        let tool = items.entry(id, || new_item(id, ItemKind::Tool)).tool.get_or_insert_with(ToolCall::default);
                        tool.name = block["name"].as_str().unwrap_or_default().to_owned();
                        tool.input = block["arguments"].clone();
                        // pi runs no call of a message that failed or was cut off, so nothing will report this one.
                        if matches!(message["stopReason"].as_str(), Some("error" | "aborted")) {
                            tool.status = ToolStatus::Lost;
                        }
                        changed.push(id.to_owned());
                    }
                    _ => {}
                }
            }
            // Clients saw these start, and a message that failed or was cut off can leave a block out.
            let own = message["timestamp"].as_u64().map(|at| format!("m{at}:"));
            for item in items.items.iter_mut().filter(|item| item.streaming && own.as_ref().is_some_and(|own| item.id.starts_with(own))) {
                item.streaming = false;
                changed.push(item.id.clone());
            }
            changed
        }
        "toolResult" => {
            let Some(id) = message["toolCallId"].as_str() else { return Vec::new() };
            let tool = items.entry(id, || new_item(id, ItemKind::Tool)).tool.get_or_insert_with(ToolCall::default);
            if tool.name.is_empty() {
                tool.name = message["toolName"].as_str().unwrap_or_default().to_owned();
            }
            subagents::report(tool, &message["details"]);
            tool.output = clip(&text_of(&message["content"]), MAX_OUTPUT);
            tool.status = if message["isError"] == true { ToolStatus::Failed } else { ToolStatus::Done };
            let mut adopted = background::call_ended(items, id, &message["details"], aborted);
            adopted.extend(shells::call_ended(items, id, &message["details"]));
            let images = images_of(items, &message["content"]);
            if let Some(item) = items.get_mut(id).filter(|_| !images.is_empty()) {
                item.images = images;
            }
            let mut changed = vec![id.to_owned()];
            changed.extend(adopted);
            changed.extend(nested_calls(items, id, &message["nestedCalls"]));
            changed
        }
        "custom" => {
            let mut changed = background::notice(items, message);
            changed.extend(shells::notice(items, &message["details"]));
            changed
        }
        _ => Vec::new(),
    }
}

/// The calls that call `id` made itself, once it has ended. Live, each had records of its own. The session file has only this list in
/// the caller's result, with no outputs and at most 256 calls.
fn nested_calls(items: &mut Transcript, id: &str, nested: &Value) -> Vec<String> {
    let mut changed = Vec::new();
    for call in nested["calls"].as_array().into_iter().flatten() {
        let Some((call_id, (caller, _))) = call["id"].as_str().and_then(|id| Some((id, id.rsplit_once('/')?))) else { continue };
        if items.get(call_id).is_some() {
            continue;
        }
        let tool = ToolCall {
            name: call["name"].as_str().unwrap_or_default().to_owned(),
            input: call["arguments"].clone(),
            output: call["error"].as_str().unwrap_or_default().to_owned(),
            status: match call["status"].as_str() {
                Some("ok") => ToolStatus::Done,
                Some("error") => ToolStatus::Failed,
                _ => ToolStatus::Lost,
            },
            ..ToolCall::default()
        };
        items.nest(Item { tool: Some(tool), ..new_item(call_id, ItemKind::Tool) }, caller);
        changed.push(call_id.to_owned());
    }
    let inside = format!("{id}/");
    for item in items.items.iter_mut().filter(|item| item.id.starts_with(&inside)) {
        let Some(tool) = item.tool.as_mut().filter(|tool| tool.nested_in.is_some() && tool.status == ToolStatus::Running) else { continue };
        tool.status = ToolStatus::Lost;
        adapter::lose_subagents(tool);
        changed.push(item.id.clone());
    }
    changed
}

/// Folds pi's events into items and answers what pi waits on.
#[derive(Default)]
pub(crate) struct Fold {
    /// The assistant message that streams: its `message_start`, whose timestamp names its blocks.
    streaming: Option<Value>,
    /// The last failure of this run, reported when it settles.
    error: Option<String>,
    /// What pi does between its steps: it waits to try the model again, or compacts.
    doing: Option<String>,
    /// A run is going: a prompt sent now must say how pi queues it.
    running: bool,
    requests: u64,
    /// The prompts pi has not answered: request id to the text and whether it was sent as a steer.
    unanswered: BTreeMap<String, (String, bool)>,
    /// The ones a stop gave up on (`release_interrupt`). They hold no other stop, but pi can still queue one and answer it.
    given_up: BTreeMap<String, (String, bool)>,
    /// The prompts pi refused while it had others to answer, with its reasons. Those answers tell whether they can go out again.
    refused: Vec<(String, String)>,
    /// A stop whose abort waits until pi has answered the prompts before it (`interrupt`).
    stop_waits: bool,
    /// The steers that wait in pi, as its last `queue_update` lists them: the person's, and those an extension sent.
    queued: Vec<String>,
    /// The ones in `queued` that are the person's.
    own_queued: Vec<String>,
    /// The aborts pi has not answered. It answers one after the run it ended has settled, or at once when none ran.
    aborts: u32,
    /// The ids of the dialogs pi waits on: an interrupt cancels them, since pi blocks until each has a response.
    dialogs: BTreeSet<String>,
    /// The ones an interrupt cancelled, whose cards close when the run settles.
    cancelled: BTreeSet<String>,
    /// What pi said about its models since the runtime last took it.
    pub(crate) news: ModelNews,
    /// The slash commands of pi's extensions, once pi has listed them. A command that no extension has goes to the model as a paid turn.
    extension_commands: Option<BTreeSet<String>>,
    /// The stops of subagents and background shells that are not over: pi has not answered, or what it stops still shows as open.
    stops: Vec<SentStop>,
    /// A replay is under way, and only its end tells whether a run goes that a message would have to steer.
    catching_up: bool,
    /// Messages sent during the replay, or after a stop that pi has not answered: pi queues a steer that comes while it aborts, and then
    /// starts no run for it.
    held: Vec<(String, Attachments)>,
}

struct SentStop {
    id: String,
    message: String,
    call: String,
    /// The subagents it stops; none for the background shell of the call.
    children: Vec<String>,
    answered: bool,
    /// Something failed while pi ran it. pi says so right before it answers the stop, and names no stop: all that wait count as refused,
    /// so at worst one is sent twice.
    refused: bool,
    asked_at: Instant,
}

/// How long a stop keeps a second one of the same subagent back. pi-subagents ends one within a few seconds, and a stop that pi took can
/// still come to nothing.
const STOP_WAIT: Duration = Duration::from_secs(15);

/// The ids of the prompts that stop a subagent or a background shell start with this. They are the daemon's own: no answer to one ends a turn, counts as the
/// person's message or lets the queue go on.
const STOP_REQUEST: &str = "stop-";
/// What those of a background shell start with. The id is all that a replay or an answer has to tell what the stop was for.
const SHELL_STOP_REQUEST: &str = "stop-shell-";

fn is_stop(record: &Value) -> bool {
    record["id"].as_str().is_some_and(|id| id.starts_with(STOP_REQUEST))
}

/// Says in the conversation why the stop `stop` failed. Answers the item's id.
fn not_stopped(items: &mut Transcript, stop: &str, record: &Value) -> String {
    let id = format!("notice-{stop}");
    let what = if stop.starts_with(SHELL_STOP_REQUEST) { "background shell" } else { "subagent" };
    let text = format!("pi did not stop the {what}: {}", record["error"].as_str().unwrap_or("it gave no reason"));
    items.entry(&id, || Item { text, ..new_item(&id, ItemKind::Notice) });
    id
}

fn refusal(record: &Value) -> String {
    record["error"].as_str().unwrap_or("pi refused the prompt").to_owned()
}

fn extension_commands(data: &Value) -> BTreeSet<String> {
    data["commands"].as_array().into_iter().flatten().filter(|c| c["source"] == "extension").filter_map(|c| c["name"].as_str().map(str::to_owned)).collect()
}

fn list_commands() -> Value {
    json!({ "id": "commands-1", "type": "get_commands" })
}

impl Fold {
    /// Whether pi has the command that `stop` needs.
    fn takes(&self, stop: &background::Stop) -> Result<(), String> {
        match &self.extension_commands {
            None => Err("pi has not listed its commands yet. Try again in a moment.".to_owned()),
            Some(commands) if commands.contains(&stop.command) => Ok(()),
            Some(_) if stop.command == background::STOP_COMMAND => Err(format!("pi has no /{} command, so this subagent cannot be stopped. A newer pi-subagents has it.", stop.command)),
            Some(_) => Err(background::NO_STOP.to_owned()),
        }
    }

    /// pi answered a stop. One that was refused can be sent again. Answers the ids of the items that changed.
    fn stop_answered(&mut self, items: &mut Transcript, record: &Value) -> Vec<String> {
        let failed = record["success"] == false;
        if let Some(at) = self.stops.iter().position(|stop| record["id"] == stop.id.as_str()) {
            if failed || self.stops[at].refused {
                self.stops.remove(at);
            } else {
                self.stops[at].answered = true;
            }
        }
        if !failed {
            return Vec::new();
        }
        vec![not_stopped(items, record["id"].as_str().unwrap_or_default(), record)]
    }

    fn refuse_waiting_stops(&mut self) {
        self.stops.iter_mut().filter(|stop| !stop.answered).for_each(|stop| stop.refused = true);
    }

    /// An extension's command threw. pi answers it as handled all the same. Answers the ids of the items that changed.
    fn command_threw(&mut self, items: &mut Transcript, record: &Value) -> Vec<String> {
        let Some(command) = record["extensionPath"].as_str().and_then(|path| path.strip_prefix("command:")) else { return Vec::new() };
        let ran = |stop: &&SentStop| !stop.answered && stop.message.strip_prefix('/').and_then(|line| line.split(' ').next()) == Some(command);
        let unsaid = |stop: &&SentStop| items.get(&format!("notice-{}", stop.id)).is_none();
        let Some(id) = self.stops.iter().filter(ran).find(unsaid).map(|stop| stop.id.clone()) else { return Vec::new() };
        self.refuse_waiting_stops();
        vec![not_stopped(items, &id, record)]
    }

    /// Forgets the stops whose subagents or shell have ended, so one that goes on again can be stopped again, and those that have had their time.
    fn drop_done_stops(&mut self, items: &Transcript) {
        self.stops.retain(|stop| {
            let tool = items.get(&stop.call).and_then(|item| item.tool.as_ref());
            let open = || tool.is_some_and(|tool| tool.subagents.iter().any(|child| child.status.open() && stop.children.contains(&child.id)));
            let runs = || stop.children.is_empty() && tool.and_then(|tool| tool.background.as_ref()).is_some_and(BackgroundTask::running);
            stop.asked_at.elapsed() < STOP_WAIT && (!stop.answered || open() || runs())
        });
    }

    /// The prompt that runs the stop command `message`, whose id starts with `request`.
    fn stop(&mut self, items: &Transcript, request: &str, message: String, call: &str, children: Vec<String>) -> Value {
        self.requests += 1;
        // A pi that starts again counts from the start, and the notice of an earlier stop would stand in for this one's.
        while items.get(&format!("notice-{request}{}", self.requests)).is_some() {
            self.requests += 1;
        }
        let id = format!("{request}{}", self.requests);
        let prompt = json!({ "id": id, "type": "prompt", "message": message });
        self.stops.push(SentStop { id, message, call: call.to_owned(), children, answered: false, refused: false, asked_at: Instant::now() });
        prompt
    }

    fn note_prompt(&mut self, record: &Value) {
        if let (Some(id), Some(text)) = (record["id"].as_str(), self.message_text(record)) {
            self.unanswered.insert(id.to_owned(), (text, record["streamingBehavior"] == "steer"));
        }
    }

    fn prompt(&mut self, text: &str, attachments: &Attachments) -> Value {
        self.requests += 1;
        let (images, unread) = prompt_images(attachments);
        let rest = Attachments { images: unread, files: attachments.files.clone(), ..Attachments::default() };
        let mut prompt = json!({ "id": format!("prompt-{}", self.requests), "type": "prompt", "message": rest.in_text(text) });
        if !images.is_empty() {
            prompt["images"] = Value::Array(images);
        }
        // pi can have begun the run of a prompt it has not answered, and refuses one that does not steer it. With no run in the end, a steer
        // starts one.
        if self.running || !self.unanswered.is_empty() {
            prompt["streamingBehavior"] = json!("steer");
        }
        self.note_prompt(&prompt);
        prompt
    }

    /// Sends the messages it holds, once nothing keeps them back.
    fn release_held(&mut self) -> Vec<Value> {
        if self.holds() {
            return Vec::new();
        }
        std::mem::take(&mut self.held).iter().map(|(text, attachments)| self.prompt(text, attachments)).collect()
    }

    fn holds(&self) -> bool {
        self.catching_up || self.stop_waits || self.aborts > 0
    }

    /// Whether an abort now would miss a prompt from before it: a steer that pi has yet to queue, or one whose run pi has yet to begin.
    fn abort_comes_early(&self) -> bool {
        self.unanswered.values().any(|(_, steer)| *steer || !self.running)
    }

    /// Whether a prompt that came to nothing leaves the turn to another one.
    fn another_goes_on(&self) -> bool {
        self.running || !self.unanswered.is_empty()
    }

    /// pi answered a prompt. One it refused goes out again after the turn of another one; with no other it would only be refused again, and
    /// so would the ones it refused before it. One that an extension handled never shows as a message. One it queued is the last text
    /// it listed before the answer, written out when it was a template. The last answer a stop waits for lets the stop go out.
    fn prompt_answered(&mut self, record: &Value) -> Vec<Value> {
        let answered = record["id"].as_str().and_then(|id| self.unanswered.remove(id).or_else(|| self.given_up.remove(id)));
        if let Some((text, steer)) = answered {
            let refused = record["success"] == false;
            if refused {
                self.refused.push((text.clone(), refusal(record)));
            }
            if !refused || self.running {
                self.hand_back_refused();
            } else if self.unanswered.is_empty() {
                self.news.not_taken.append(&mut self.refused);
            }
            if !refused && record["data"]["disposition"] == "handled" {
                self.news.taken.push(text);
            } else if !refused && (record["data"]["disposition"] == "queued" || steer && record["data"]["disposition"].is_null()) {
                self.own_queued.extend(self.queued.last().cloned());
            }
        }
        if self.abort_comes_early() { Vec::new() } else { self.release_interrupt() }
    }

    fn hand_back_refused(&mut self) {
        self.news.handed_back.extend(std::mem::take(&mut self.refused).into_iter().map(|(text, _)| text));
    }

    /// Takes back the person's messages waiting in pi, when it holds any or can hold one it has not answered. pi throws away what
    /// its extensions queued too and does not hand their notices back, so a stop with nothing to take back leaves the queue alone.
    fn clear(&mut self) -> Option<Value> {
        (!self.own_queued.is_empty() || !self.unanswered.is_empty()).then(|| self.request("clear", "clear_queue"))
    }

    /// Closes the cards of the dialogs an interrupt cancelled. Answers their items' ids.
    fn close_cancelled(&mut self, items: &mut Transcript) -> Vec<String> {
        std::mem::take(&mut self.cancelled).iter().filter_map(|id| close_dialog(items, id)).collect()
    }

    fn abort(&mut self) -> Value {
        self.aborts += 1;
        self.request("abort", "abort")
    }

    fn request(&mut self, name: &str, command: &str) -> Value {
        self.requests += 1;
        json!({ "id": format!("{name}-{}", self.requests), "type": command })
    }

    fn update(&mut self, items: &mut Transcript, event: &Value) -> Vec<String> {
        let Some(message) = &self.streaming else { return Vec::new() };
        let Some(index) = event["contentIndex"].as_u64().and_then(|i| usize::try_from(i).ok()) else { return Vec::new() };
        let kind = match event["type"].as_str().unwrap_or_default() {
            "text_start" | "text_delta" | "text_end" => ItemKind::Assistant,
            "thinking_start" | "thinking_delta" | "thinking_end" => ItemKind::Thinking,
            "toolcall_start" => {
                let Some(id) = event["id"].as_str() else { return Vec::new() };
                let tool = items.entry(id, || new_item(id, ItemKind::Tool)).tool.get_or_insert_with(ToolCall::default);
                tool.name = event["toolName"].as_str().unwrap_or_default().to_owned();
                return vec![id.to_owned()];
            }
            "toolcall_end" => {
                let call = &event["toolCall"];
                let Some(id) = call["id"].as_str() else { return Vec::new() };
                let tool = items.entry(id, || new_item(id, ItemKind::Tool)).tool.get_or_insert_with(ToolCall::default);
                tool.name = call["name"].as_str().unwrap_or_default().to_owned();
                tool.input = call["arguments"].clone();
                return vec![id.to_owned()];
            }
            _ => return Vec::new(),
        };
        let Some(id) = block_id(message, index) else { return Vec::new() };
        let item = items.entry(&id, || Item { streaming: true, ..new_item(&id, kind) });
        match event["type"].as_str().unwrap_or_default() {
            "text_delta" | "thinking_delta" => item.text.push_str(event["delta"].as_str().unwrap_or_default()),
            "text_end" | "thinking_end" => {
                item.text = event["content"].as_str().unwrap_or_default().to_owned();
                item.streaming = false;
            }
            _ => {}
        }
        vec![id]
    }
}

impl FoldApi for Fold {
    /// The records that ask pi for its model, its models, its commands and how full its context is.
    fn start(&mut self) -> Vec<Value> {
        vec![json!({ "id": "state-1", "type": "get_state" }), json!({ "id": "models-1", "type": "get_available_models" }), list_commands(), session_stats()]
    }

    /// The records that switch pi's model and thinking level, which it does at once. `model` is `provider/id`.
    fn choose(&mut self, model: Option<&str>, effort: Option<&str>) -> Vec<Value> {
        self.requests += 1;
        let mut out = Vec::new();
        if let Some((provider, id)) = model.and_then(|m| m.split_once('/')) {
            out.push(json!({ "id": format!("model-{}", self.requests), "type": "set_model", "provider": provider, "modelId": id }));
        }
        if let Some(level) = effort {
            out.push(json!({ "id": format!("level-{}", self.requests), "type": "set_thinking_level", "level": level }));
        }
        if model.is_some() {
            out.push(session_stats());
        }
        out
    }

    fn is_reply(&self, record: &Value) -> bool {
        record["type"] == "response"
    }

    /// Applies one record: the ids of the items it changed, what the runtime has to do, and the records to write back.
    fn apply(&mut self, items: &mut Transcript, record: &Value) -> (Vec<String>, Signal, Vec<Value>) {
        let mut replies = Vec::new();
        if !self.stops.is_empty() {
            self.drop_done_stops(items);
        }
        if record["type"] == "response" && record["command"] == "prompt" {
            if is_stop(record) {
                return (self.stop_answered(items, record), Signal::None, replies);
            }
            replies.extend(self.prompt_answered(record));
            // An extension's command can add or remove commands.
            if record["data"]["disposition"] == "handled" {
                replies.push(list_commands());
            }
        }
        if record["type"] == "response" && record["command"] == "abort" {
            self.aborts = self.aborts.saturating_sub(1);
        }
        let (changed, signal) = match record["type"].as_str().unwrap_or_default() {
            "agent_start" => {
                self.news.stopped = self.stop_waits || self.aborts > 0;
                self.running = true;
                self.hand_back_refused();
                (Vec::new(), Signal::TurnBegan)
            }
            "message_start" if record["message"]["role"] == "assistant" => {
                self.doing = None;
                self.streaming = Some(record["message"].clone());
                (Vec::new(), Signal::None)
            }
            // pi drops a waiting message from its queue right before this record, not at its `message_end`.
            "message_start" if record["message"]["role"] == "user" => {
                self.news.taken.push(text_of(&record["message"]["content"]));
                (Vec::new(), Signal::None)
            }
            "message_update" => (self.update(items, &record["assistantMessageEvent"]), Signal::None),
            "message_end" => {
                let message = &record["message"];
                if message["role"] == "assistant" {
                    self.streaming = None;
                    if message["stopReason"] == "error" {
                        self.error = Some(message["errorMessage"].as_str().unwrap_or("the model call failed").to_owned());
                    }
                }
                (message_end(items, message, false, self.aborts > 0), Signal::None)
            }
            "tool_execution_start" | "tool_execution_update" | "tool_execution_end" => (tool_execution(items, record, self.aborts > 0), Signal::None),
            "auto_retry_start" => {
                self.doing = Some(match (record["attempt"].as_u64(), record["maxAttempts"].as_u64()) {
                    (Some(attempt), Some(most)) => format!("Retrying {attempt} of {most}"),
                    _ => "Retrying".to_owned(),
                });
                (Vec::new(), Signal::None)
            }
            "auto_retry_end" => {
                self.doing = None;
                self.error = (record["success"] == false).then(|| record["finalError"].as_str().unwrap_or("pi gave up retrying").to_owned());
                (Vec::new(), Signal::None)
            }
            "compaction_start" => {
                self.doing = Some("Compacting the conversation".to_owned());
                (Vec::new(), Signal::None)
            }
            "compaction_end" => {
                self.doing = None;
                // The context was full: pi compacted it and sends the message that failed again.
                if record["willRetry"] == true {
                    self.error = None;
                }
                replies.push(session_stats());
                (compacted(items, &record["result"]), Signal::None)
            }
            // An extension's own compaction has no `compaction_end`, only the entry pi wrote to its file.
            "entry_appended" if record["entry"]["type"] == "compaction" => (compacted(items, &record["entry"]), Signal::None),
            // What an extension adds as a turn settles is no message on the wire, only the entry in pi's file.
            "entry_appended" if record["entry"]["type"] == "custom_message" => (shells::notice(items, &record["entry"]["details"]), Signal::None),
            "entry_appended" if record["entry"]["type"] == "custom" => (shells::notice(items, &record["entry"]["data"]), Signal::None),
            "response" if record["success"] == true && record["command"] == "get_session_stats" => {
                let usage = &record["data"]["contextUsage"];
                self.news.context_window = usage["contextWindow"].as_u64();
                match usage["tokens"].as_u64() {
                    Some(tokens) => self.news.context_used = Some(tokens),
                    None => self.news.context_cleared = true,
                }
                (Vec::new(), Signal::None)
            }
            "response" if record["success"] == true && record["command"] == "clear_queue" => {
                let texts = record["data"]["steering"].as_array().into_iter().flatten();
                self.news.handed_back.extend(texts.filter_map(|t| t.as_str().map(str::to_owned)));
                (Vec::new(), Signal::None)
            }
            "queue_update" => {
                self.queued = record["steering"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_owned)).collect();
                self.own_queued.retain(|text| self.queued.contains(text));
                (Vec::new(), Signal::None)
            }
            "agent_settled" => {
                self.news.stopped = self.aborts > 0 && record["aborted"] == true;
                self.running = false;
                self.streaming = None;
                self.doing = None;
                let mut closed = self.close_cancelled(items);
                closed.extend(background::adopt(items));
                replies.push(session_stats());
                let error = self.error.take().filter(|_| record["aborted"] != true);
                (closed, Signal::TurnDone { error })
            }
            "response" if record["success"] == false && record["command"] == "prompt" && !self.another_goes_on() => (Vec::new(), Signal::TurnDone { error: Some(refusal(record)) }),
            // A prompt that ran no model work (an extension command) never settles, so it ends the turn here.
            "response" if record["command"] == "prompt" && record["data"]["disposition"] == "handled" && !self.another_goes_on() => (self.close_cancelled(items), Signal::TurnDone { error: None }),
            // A stop of a dialog that an extension opened between turns: no run settles after it.
            "response" if record["command"] == "abort" && !self.running && self.unanswered.is_empty() && !self.cancelled.is_empty() => {
                self.news.stopped = true;
                (self.close_cancelled(items), Signal::TurnDone { error: None })
            }
            "response" if record["success"] == true && record["command"] == "get_state" => {
                self.news.model = model_value(&record["data"]["model"]);
                self.news.effort = record["data"]["thinkingLevel"].as_str().map(str::to_owned);
                (Vec::new(), Signal::None)
            }
            "response" if record["success"] == true && record["command"] == "get_available_models" => {
                self.news.models = Some(models_of(&record["data"]));
                (Vec::new(), Signal::None)
            }
            "response" if record["success"] == true && record["command"] == "get_commands" => {
                self.news.commands = Some(commands_of(&record["data"]));
                self.extension_commands = Some(extension_commands(&record["data"]));
                (Vec::new(), Signal::None)
            }
            "extension_error" => (self.command_threw(items, record), Signal::None),
            "extension_ui_request" => match (record["method"].as_str(), record["id"].as_str()) {
                (Some(method @ ("select" | "confirm" | "input" | "editor")), Some(id)) => {
                    let tool = dialog_item(id);
                    let input = json!({ "questions": [ui::dialog_question(method, record)], "piDialog": method, "timeoutMs": record["timeout"] });
                    let call = ToolCall { name: QUESTION_TOOL.into(), input, status: ToolStatus::Asking, request: Some(id.to_owned()), ..ToolCall::default() };
                    items.entry(&tool, || new_item(&tool, ItemKind::Tool)).tool = Some(call);
                    self.dialogs.insert(id.to_owned());
                    (vec![tool.clone()], Signal::Asking { request: id.to_owned(), tool })
                }
                (Some("notify"), Some(id)) => match ui::notice(record) {
                    Some(text) => {
                        if record["notifyType"] == "error" {
                            self.refuse_waiting_stops();
                        }
                        let id = format!("notice-{id}");
                        items.entry(&id, || Item { text, ..new_item(&id, ItemKind::Notice) });
                        (vec![id], Signal::None)
                    }
                    None => (Vec::new(), Signal::None),
                },
                (Some("setWidget"), _) => {
                    self.news.extension_ui.extend(ui::shown(record));
                    (background::widget(items, record), Signal::None)
                }
                // `set_editor_text` would overwrite what the person writes, and `setTitle` names a terminal's window.
                _ => {
                    self.news.extension_ui.extend(ui::shown(record));
                    (Vec::new(), Signal::None)
                }
            },
            _ => (Vec::new(), Signal::None),
        };
        replies.extend(self.release_held());
        (changed, signal, replies)
    }

    fn steer(&self) -> Steer {
        Steer::Native
    }

    /// The records that send the person's text. A prompt sent while a run goes must say how pi queues it: as a steer,
    /// pi delivers it after the current assistant turn finishes its tool calls, before its next model call.
    fn send(&mut self, text: &str, attachments: &Attachments) -> Vec<Value> {
        self.held.push((text.to_owned(), attachments.clone()));
        self.release_held()
    }

    fn message_text(&self, record: &Value) -> Option<String> {
        record["message"].as_str().filter(|_| record["type"] == "prompt" && !is_stop(record)).map(str::to_owned)
    }

    fn can_stop_subagent(&self, items: &Transcript, call: &str, child: &str) -> Result<(), String> {
        self.takes(&background::stop_of(items, call, child)?)
    }

    fn stop_subagents(&mut self, items: &Transcript, call: &str, child: Option<&str>) -> Result<Vec<Value>, String> {
        let stops = child.map_or_else(|| background::stops_of(items, call), |child| background::stop_of(items, call, child).map(|stop| vec![stop]))?;
        stops.iter().try_for_each(|stop| self.takes(stop))?;
        self.drop_done_stops(items);
        let mut out = Vec::new();
        for background::Stop { command, arguments, children } in stops {
            let message = format!("/{command} {arguments}");
            let covers = |sent: &SentStop| sent.message == message || child.is_some_and(|child| sent.call == call && sent.children.iter().any(|id| id == child));
            if self.stops.iter().any(covers) {
                continue;
            }
            out.push(self.stop(items, STOP_REQUEST, message, call, children));
        }
        Ok(out)
    }

    fn stop_task(&mut self, items: &Transcript, call: &str) -> Result<Vec<Value>, String> {
        let Some(line) = shells::stop_line(items, call) else { return Ok(Vec::new()) };
        let command = line.split(' ').next().unwrap_or_default();
        match &self.extension_commands {
            None => return Err("pi has not listed its commands yet. Try again in a moment.".to_owned()),
            Some(commands) if !commands.contains(command) => return Err(format!("pi has no /{command} command, so this shell cannot be stopped from here.")),
            Some(_) => {}
        }
        self.drop_done_stops(items);
        let message = format!("/{line}");
        if self.stops.iter().any(|sent| sent.message == message) {
            return Ok(Vec::new());
        }
        Ok(vec![self.stop(items, SHELL_STOP_REQUEST, message, call, Vec::new())])
    }

    fn held_messages(&self) -> usize {
        self.held.len()
    }

    fn drop_held(&mut self) -> bool {
        !std::mem::take(&mut self.held).is_empty()
    }

    fn caught_up(&mut self) -> Vec<Value> {
        self.catching_up = false;
        std::iter::once(list_commands()).chain(self.release_held()).collect()
    }

    /// The queue first, or pi still gives the model a message that waits in it: some in the run that stops, the rest with
    /// the next prompt. The abort, then a cancel for each dialog still open: the abort does not release a dialog pi waits on.
    ///
    /// pi queues a steer some time after it reads it, so a clear right behind one misses it, and the aborted run ends within
    /// milliseconds and takes it. It also forgets an abort that comes before the run of the first prompt. With such a prompt unanswered the
    /// abort therefore waits for the answer, and the queue is cleared once
    /// more before it (`prompt_answered`). An extension can keep that answer back, so the wait has an end (`release_interrupt`) and a
    /// second stop does not wait.
    fn interrupt(&mut self) -> Vec<Value> {
        let clear = self.clear();
        self.stop_waits = !self.stop_waits && self.abort_comes_early();
        let abort = (!self.stop_waits).then(|| self.abort());
        self.cancelled.extend(self.dialogs.iter().cloned());
        let cancels = std::mem::take(&mut self.dialogs).into_iter().map(|id| json!({ "type": "extension_ui_response", "id": id, "cancelled": true }));
        clear.into_iter().chain(abort).chain(cancels).collect()
    }

    fn take_refused_at_end(&mut self) -> Vec<String> {
        // Also the ones that `release_interrupt` handed back, which wait for a record that does not come now.
        self.hand_back_refused();
        self.news.handed_back.append(&mut self.own_queued);
        std::mem::take(&mut self.news.handed_back)
    }

    fn release_interrupt(&mut self) -> Vec<Value> {
        if !std::mem::take(&mut self.stop_waits) {
            return Vec::new();
        }
        let clear = self.clear();
        self.hand_back_refused();
        // A steer that never went in whole gets no answer: it must not hold the next stop too.
        self.given_up.append(&mut self.unanswered);
        clear.into_iter().chain([self.abort()]).collect()
    }

    /// The response to an extension dialog: the first answer is the pick or the typed text. No answers and no allow
    /// cancels the dialog.
    fn answer(&self, _request: &str, held: &Value, allow: bool, _message: Option<&str>, answers: Option<&BTreeMap<String, Vec<String>>>, _mode: Option<&str>) -> Value {
        let id = &held["id"];
        let first = answers.and_then(|a| a.values().next()).and_then(|v| v.first());
        let Some(first) = first.filter(|_| allow || answers.is_some()) else {
            return json!({ "type": "extension_ui_response", "id": id, "cancelled": true });
        };
        match held["method"].as_str() {
            Some("confirm") => json!({ "type": "extension_ui_response", "id": id, "confirmed": first == "Yes" }),
            _ => json!({ "type": "extension_ui_response", "id": id, "value": first }),
        }
    }

    /// A dialog's answer goes to an extension's code. A guest's decline cancels it, as the host's does.
    fn guest_answer(&self, request: &str, held: &Value, _tool: &ToolCall, answer: &adapter::GuestAnswer) -> Result<Value, &'static str> {
        if !answer.allow && answer.answers.is_some() {
            return Err("A decline takes no answers");
        }
        Ok(self.answer(request, held, answer.allow, None, answer.answers.as_ref(), None))
    }

    fn answer_text_is_data(&self) -> bool {
        true
    }

    fn doing(&self) -> Option<&str> {
        self.doing.as_deref()
    }

    fn take_news(&mut self) -> ModelNews {
        std::mem::take(&mut self.news)
    }

    fn held_for(&self, request: &str, tool_input: Value) -> Value {
        json!({ "id": request, "method": tool_input["piDialog"], "timeoutMs": tool_input["timeoutMs"] })
    }

    /// pi settles a dialog by itself at its timeout, and does not say so. It reads 0 as no timeout.
    fn waits_for_ms(&self, held: &Value) -> Option<u64> {
        held["timeoutMs"].as_u64().filter(|ms| *ms > 0)
    }

    fn closed(&mut self, request: &str) {
        self.dialogs.remove(request);
    }

    fn at_rest(&self) -> bool {
        !self.running && self.streaming.is_none() && self.dialogs.is_empty()
    }

    /// An extension can ask without a run, and pi never says that it stopped waiting. That includes an extension that drops its
    /// own dialog with an AbortSignal: the card then stays, and holds the queue, until the person answers or stops.
    fn questions_outlive_turns(&self) -> bool {
        true
    }

    fn refused(&self, record: &Value) -> bool {
        record["cancelled"] == true
    }

    fn replay_sent(&mut self, record: &Value) -> Option<String> {
        self.note_prompt(record);
        // pi's answer to it is in the log too, and counts it down again.
        if record["type"] == "abort" {
            self.aborts += 1;
        }
        if let Some(n) = record["id"].as_str().and_then(|id| ["prompt-", SHELL_STOP_REQUEST, STOP_REQUEST].iter().find_map(|start| id.strip_prefix(start))?.parse().ok()) {
            self.requests = self.requests.max(n);
        }
        let answered = record["id"].as_str().filter(|_| record["type"] == "extension_ui_response")?;
        self.dialogs.remove(answered);
        Some(answered.to_owned())
    }
}

fn dialog_item(id: &str) -> String {
    format!("dialog-{id}")
}

/// Closes the card of dialog `id`, which was cancelled. Answers its item's id when it was still open.
fn close_dialog(items: &mut Transcript, id: &str) -> Option<String> {
    let item = dialog_item(id);
    let tool = items.get_mut(&item)?.tool.as_mut().filter(|tool| tool.status == ToolStatus::Asking)?;
    (tool.status, tool.request) = (ToolStatus::Denied, None);
    Some(item)
}

/// Asks pi how full the context is. pi counts it itself (`contextUsage`, the number its footer shows), so it is asked
/// at start, after each run, after a compaction and after a model switch instead of summing usage here.
fn session_stats() -> Value {
    json!({ "id": "stats", "type": "get_session_stats" })
}

/// The pi session format the writer follows is version 3, as pi 1.7.0 writes it.
const SESSION_VERSION: u64 = 3;

/// What a carried assistant message names as its source: the turns of the agent it came from. pi reads a message from
/// another provider as foreign, so it rewrites thinking and tool ids for its own model. pi never sends an earlier
/// message's model anywhere. The labels are ones pi writes itself: its `anthropic` and `openai-codex` providers.
fn carried_label(source: Agent) -> [&'static str; 3] {
    match source {
        Agent::Codex => ["openai-codex-responses", "openai-codex", "gpt-5.6-luna"],
        _ => ["anthropic-messages", "anthropic", "claude-haiku-4-5"],
    }
}

/// Writes `items` as a new pi session in `folder` (pi's session folder for the working folder `cwd`) and answers its
/// id. The messages form one branch: each entry names the one before as its parent.
///
/// pi resumes with the model the session last names, so the carried messages' claude label would send it to a
/// provider it may not be logged in to. A closing `model_change` to `model`, pi's own default, makes it resume there
/// (pi 1.7.0, tested live); with no default known the labels go, and pi warns once and takes its default.
pub(crate) fn write_transcript(folder: &Path, cwd: &str, items: &[Item], model: Option<(String, String)>, source: Agent) -> Result<String, String> {
    let steps = super::write::steps(items);
    let started = crate::now_ms() - steps.len() as i64 - 2;
    let id = super::write::uuid_v7(started);
    let header = json!({ "type": "session", "version": SESSION_VERSION, "id": id, "timestamp": super::write::iso(started), "cwd": cwd });
    let mut writer = EntryWriter {
        at_ms: started,
        parent: None,
        ids: std::collections::HashSet::new(),
        pending: Vec::new(),
        names: std::collections::HashMap::new(),
        records: vec![header],
        label: model.is_some().then(|| carried_label(source)),
    };
    for step in &steps {
        writer.step(step);
    }
    writer.flush();
    if let Some((provider, model_id)) = model {
        writer.entry(|_| json!({ "type": "model_change", "provider": provider, "modelId": model_id }));
    }
    let name = format!("{}_{id}.jsonl", super::write::iso(started).replace([':', '.'], "-"));
    super::write::write_atomically(folder, &name, &writer.records)?;
    Ok(id)
}

struct EntryWriter {
    /// The last message's time. Each message takes the next millisecond: pi names a message's item by its time.
    at_ms: i64,
    parent: Option<String>,
    ids: std::collections::HashSet<String>,
    /// The content blocks of the assistant message being built, written when a tool result or a user message comes.
    pending: Vec<Value>,
    /// Each call's pi tool name, which its result repeats.
    names: std::collections::HashMap<String, String>,
    records: Vec<Value>,
    /// The api, provider and model carried assistant messages name; none when pi has no model of its own to resume on
    /// (see `write_transcript`).
    label: Option<[&'static str; 3]>,
}

impl EntryWriter {
    fn step(&mut self, step: &super::write::Step) {
        use super::write::Step;
        match step {
            Step::User(text) => {
                self.flush();
                self.message(|at| json!({ "role": "user", "content": super::write::text_blocks(text), "timestamp": at }));
            }
            Step::Assistant(text) => self.pending.push(json!({ "type": "text", "text": text })),
            Step::Call(call) => {
                let (name, arguments) = pi_call(call);
                self.names.insert(call.id.clone(), name.clone());
                self.pending.push(json!({ "type": "toolCall", "id": call.id, "name": name, "arguments": arguments }));
            }
            Step::Result(outcome) => {
                self.flush();
                let name = self.names.get(&outcome.id).cloned().unwrap_or_default();
                self.message(
                    |at| json!({ "role": "toolResult", "toolCallId": outcome.id, "toolName": name, "content": super::write::text_blocks(&outcome.text), "isError": outcome.error, "timestamp": at }),
                );
            }
        }
    }

    fn flush(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let content = std::mem::take(&mut self.pending);
        let stop = if content.last().is_some_and(|block| block["type"] == "toolCall") { "toolUse" } else { "stop" };
        let cost = json!({ "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 });
        let label = self.label;
        self.message(|at| {
            let mut message = json!({
                "role": "assistant", "content": content,
                "usage": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "totalTokens": 0, "cost": cost },
                "stopReason": stop, "timestamp": at,
            });
            if let Some([api, provider, model]) = label {
                message["api"] = json!(api);
                message["provider"] = json!(provider);
                message["model"] = json!(model);
            }
            message
        });
    }

    /// Appends a message entry under the one before it; `build` gets the message's time in ms.
    fn message(&mut self, build: impl FnOnce(i64) -> Value) {
        self.entry(|at| json!({ "type": "message", "message": build(at) }));
    }

    /// Appends an entry under the one before it: `build` gives its type and fields, and gets its time in ms.
    fn entry(&mut self, build: impl FnOnce(i64) -> Value) {
        self.at_ms += 1;
        let id = loop {
            let id = super::write::random_hex(4);
            if self.ids.insert(id.clone()) {
                break id;
            }
        };
        let mut entry = build(self.at_ms);
        entry["id"] = json!(id);
        entry["parentId"] = json!(self.parent);
        entry["timestamp"] = json!(super::write::iso(self.at_ms));
        self.records.push(entry);
        self.parent = Some(id);
    }
}

/// The tool a call is in pi: its name and its arguments in pi's shape. A call that lacks the fields its kind needs,
/// and any kind pi has no tool for, keeps its own name and input.
fn pi_call(call: &super::write::Call) -> (String, serde_json::Map<String, Value>) {
    use super::write::{edits, object, pick, text_field};
    let input = object(&call.input);
    let path = text_field(&input, &["path", "file_path"]);
    let mapped = match (call.kind, path) {
        (Some(ToolKind::Read), Some(path)) => {
            let mut mapped = serde_json::Map::from_iter([("path".to_owned(), json!(path))]);
            mapped.extend(pick(&input, &["offset", "limit"]));
            Some(("read", mapped))
        }
        (Some(ToolKind::Write), Some(path)) => {
            text_field(&input, &["content"]).map(|content| ("write", serde_json::Map::from_iter([("path".to_owned(), json!(path)), ("content".to_owned(), json!(content))])))
        }
        (Some(ToolKind::Edit), Some(path)) => {
            let list: Vec<Value> = edits(&input).iter().map(|(old, new)| json!({ "oldText": old, "newText": new })).collect();
            (!list.is_empty()).then(|| ("edit", serde_json::Map::from_iter([("path".to_owned(), json!(path)), ("edits".to_owned(), Value::Array(list))])))
        }
        (Some(ToolKind::Shell), _) => text_field(&input, &["command"]).map(|command| ("bash", serde_json::Map::from_iter([("command".to_owned(), json!(command))]))),
        (Some(ToolKind::Grep), _) => Some(("grep", input.clone())),
        (Some(ToolKind::Glob), _) => text_field(&input, &["pattern"]).map(|_| ("find", input.clone())),
        _ => None,
    };
    match mapped {
        Some((name, input)) => (name.to_owned(), input),
        None => (call.name.clone(), input),
    }
}

/// pi's side of `AgentAdapter`.
pub(crate) struct Adapter;

impl AgentAdapter for Adapter {
    fn terminal_commands(&self) -> &'static [(&'static str, &'static str)] {
        &[("login", "Sign in to a provider"), ("logout", "Sign out from a provider"), ("settings", "Open the settings")]
    }

    fn takes_image_bytes(&self) -> bool {
        true
    }

    fn name(&self) -> &'static str {
        "pi"
    }

    /// pi asks no approval of its own; an extension's dialog is no command, so its share has no level.
    fn never_asks(&self) -> bool {
        true
    }

    fn writes_history(&self) -> bool {
        true
    }

    fn write_history(&self, inner: &Arc<Inner>, items: &[Item], cwd: &Path, source: Agent) -> Result<String, String> {
        let folder = self.store(inner).and_then(|store| store.folder(cwd)).ok_or("pi's session folder is not known on this machine")?;
        let real = dunce::canonicalize(cwd).unwrap_or_else(|_| cwd.to_owned());
        write_transcript(&folder, &real.to_string_lossy(), items, agent_dir(inner).as_deref().and_then(configured_model), source)
    }

    fn read_history(&self, inner: &Arc<Inner>, slot: &Slot) -> Result<Transcript, String> {
        let session = &slot.session;
        if let (Some(id), Some(store)) = (slot.conversation(), self.store(inner))
            && let Some(file) = store.file(&session.path, id)
            && let Some(text) = super::store::read_transcript(&session.id, self.name(), &file)
        {
            let (entries, dropped) = super::store::json_lines(&text);
            super::store::log_dropped(&session.id, self.name(), &file, dropped);
            let mut items = load_entries(entries);
            background::look_up(&mut items);
            return Ok(items);
        }
        Ok(Transcript::default())
    }

    fn read_subagent(&self, inner: &Inner, slot: &Slot, source: &transcript::Source, at_work: bool, limit: usize) -> Result<transcript::Read, transcript::Refusal> {
        let sessions = sessions_dir(inner).ok_or(transcript::Refusal::NotThere)?;
        let conversation = slot.conversation().and_then(|id| session_file(&sessions, &slot.session.path, id));
        source.read(&transcript::Ask { conversation: conversation.as_deref(), sessions: &sessions, at_work, limit })
    }

    /// pi's own echo of a prompt folds to nothing (`message_end` keeps no user message live), so a replay shows the
    /// person's messages once, from the daemon's notes. A reply the old daemon sent (a cancelled editor dialog, a stats
    /// request) is not sent again: a replay sends nothing. A fresh fold counts its request ids on from the
    /// replayed prompts, since it matches pi's answers to them by id. The other responses it matches by command.
    fn reattach_fold(&self, _inner: &Arc<Inner>, _slot: &Slot, _settings: &Settings) -> Result<Box<dyn FoldApi>, RpcError> {
        Ok(Box::new(Fold { catching_up: true, ..Fold::default() }))
    }

    fn runs_hosted(&self) -> bool {
        true
    }

    fn read_history_prefix(&self, inner: &Arc<Inner>, slot: &Slot, len: u64) -> Result<Transcript, String> {
        let session = &slot.session;
        let (Some(id), Some(store)) = (slot.conversation(), self.store(inner)) else { return Ok(Transcript::default()) };
        let Some(file) = store.file(&session.path, id) else { return Ok(Transcript::default()) };
        let (entries, dropped) = super::store::json_lines(&super::store::read_prefix(&file, len)?);
        super::store::log_dropped(&session.id, self.name(), &file, dropped);
        let mut items = load_entries(entries);
        background::look_up(&mut items);
        Ok(items)
    }

    fn tool_kind(&self, name: &str) -> Option<ToolKind> {
        Some(match name.to_ascii_lowercase().as_str() {
            "bash" => ToolKind::Shell,
            "read" => ToolKind::Read,
            "write" => ToolKind::Write,
            "edit" => ToolKind::Edit,
            "grep" => ToolKind::Grep,
            "glob" | "find" | "ls" => ToolKind::Glob,
            _ => return None,
        })
    }

    fn store(&self, inner: &Inner) -> Option<Box<dyn TranscriptStore>> {
        Some(Box::new(Store(sessions_dir(inner)?)))
    }

    fn with_choice(&self, line: &str, model: Option<&str>, effort: Option<&str>) -> String {
        with_choice(line, model, effort)
    }

    fn command_choice(&self, command: &str) -> (Option<String>, Option<String>) {
        command_choice(command)
    }

    fn fresh_line(&self, line: &str, id: &str) -> Option<String> {
        Some(self.terminal_line(line, id))
    }

    /// pi forks the session into a file of its own, so the original stays as it is.
    /// pi 1.7.0 refuses `--fork` with `--no-session`, and `--no-session` alone drops the history, so the fork is saved
    /// into the scratch folder, which goes after the run. `--fork` takes the file: with `--session-dir` pi would look
    /// for an id there.
    fn summary_line(&self, line: &str, _id: &str, prompt: &str, file: Option<&Path>, scratch: &Path) -> Option<String> {
        let run = ["--fork", &file?.to_string_lossy(), "--session-dir", &scratch.to_string_lossy(), "--no-tools", "-p", prompt].map(str::to_owned);
        Some(super::built_line(driver(), line, Conversation::Fresh, &run))
    }

    fn launch(&self, inner: &Arc<Inner>, slot: &Slot, settings: &Settings) -> Result<(String, Box<dyn FoldApi>), RpcError> {
        let (id, _) = adapter::held_id(inner, slot)?;
        // pi opens the folder's session with that id or creates it, so every launch resumes.
        let line = adapter::structured_line(self, inner, slot, settings, &id, true, STRUCTURED_FLAGS, |agent, id, _| line(agent, id))?;
        Ok((line, Box::new(Fold::default())))
    }
}

/// The prompt's `images` (`{type: image, data, mimeType}`: pi takes the bytes, not a path) for the files that read, and
/// the paths of those that did not, which then go in the text.
fn prompt_images(attachments: &Attachments) -> (Vec<Value>, Vec<String>) {
    let (mut images, mut unread) = (Vec::new(), Vec::new());
    for path in &attachments.images {
        match (attachments.image_bytes.get(path), super::images::media_type_of(Path::new(path))) {
            (Some(data), Some(media_type)) => images.push(json!({ "type": "image", "data": data, "mimeType": media_type })),
            _ => unread.push(path.clone()),
        }
    }
    (images, unread)
}

fn tool_execution(items: &mut Transcript, record: &Value, aborted: bool) -> Vec<String> {
    let Some(id) = record["toolCallId"].as_str() else { return Vec::new() };
    if let Some(caller) = record["parentToolCallId"].as_str().filter(|_| items.get(id).is_none()) {
        items.nest(new_item(id, ItemKind::Tool), caller);
    }
    let tool = items.entry(id, || new_item(id, ItemKind::Tool)).tool.get_or_insert_with(ToolCall::default);
    if tool.name.is_empty() {
        tool.name = record["toolName"].as_str().unwrap_or_default().to_owned();
    }
    if tool.input.is_null() {
        tool.input = record["args"].clone();
    }
    if let Some(caller) = record["parentToolCallId"].as_str() {
        tool.nested_in = Some(caller.to_owned());
    }
    let mut changed = vec![id.to_owned()];
    match record["type"].as_str().unwrap_or_default() {
        "tool_execution_update" => {
            let details = &record["partialResult"]["details"];
            subagents::report(tool, details);
            let partial = text_of(&record["partialResult"]["content"]);
            if !partial.is_empty() {
                tool.output = clip(&partial, MAX_OUTPUT);
            }
            background::call_reports(items, id, details);
        }
        "tool_execution_end" => {
            subagents::report(tool, &record["result"]["details"]);
            tool.output = clip(&text_of(&record["result"]["content"]), MAX_OUTPUT);
            tool.status = if record["isError"] == true { ToolStatus::Failed } else { ToolStatus::Done };
            changed.extend(background::call_ended(items, id, &record["result"]["details"], aborted));
            changed.extend(shells::call_ended(items, id, &record["result"]["details"]));
        }
        _ => tool.status = ToolStatus::Running,
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use ktrlr_ops::agent::conversation::SubagentStatus;

    fn answer(id: &Value, disposition: &str) -> Value {
        json!({"id": id, "type": "response", "command": "prompt", "success": true, "data": {"disposition": disposition}})
    }

    fn refusal(id: &Value) -> Value {
        json!({"id": id, "type": "response", "command": "prompt", "success": false, "error": "no"})
    }

    fn kinds(records: &[Value]) -> Vec<&str> {
        records.iter().map(|r| r["type"].as_str().unwrap()).collect()
    }

    #[test]
    fn a_message_behind_one_pi_has_not_answered_steers_its_run() {
        let mut fold = Fold::default();
        assert!(fold.send("one", &Attachments::default())[0].get("streamingBehavior").is_none());
        assert_eq!(fold.send("two", &Attachments::default())[0]["streamingBehavior"], "steer");
    }

    #[test]
    fn a_prompt_pi_refuses_ends_no_turn_that_another_one_starts_or_runs() {
        for runs in [false, true] {
            let (mut fold, mut items) = (Fold::default(), Transcript::default());
            let one = fold.send("one", &Attachments::default())[0]["id"].clone();
            if runs {
                fold.apply(&mut items, &answer(&one, "started"));
                fold.apply(&mut items, &json!({"type": "agent_start"}));
            }
            let two = fold.send("two", &Attachments::default())[0]["id"].clone();
            assert_eq!(fold.apply(&mut items, &refusal(&two)).1, Signal::None, "{runs}");
            if !runs {
                assert!(fold.take_news().handed_back.is_empty(), "pi can refuse the other one too");
                assert_eq!(fold.apply(&mut items, &answer(&one, "started")).1, Signal::None);
            }
            let news = fold.take_news();
            assert_eq!((news.handed_back, news.not_taken.is_empty(), fold.running), (vec!["two".to_owned()], true, runs));
        }
    }

    #[test]
    fn prompts_that_pi_refuses_together_were_not_sent_in_the_order_they_came() {
        let (mut fold, mut items) = (Fold::default(), Transcript::default());
        let ids = ["one", "two", "three"].map(|text| fold.send(text, &Attachments::default())[0]["id"].clone());
        let ends = ids.each_ref().map(|id| fold.apply(&mut items, &refusal(id)).1);
        assert_eq!(ends, [Signal::None, Signal::None, Signal::TurnDone { error: Some("no".into()) }]);
        let news = fold.take_news();
        let texts: Vec<&str> = news.not_taken.iter().map(|(text, _)| text.as_str()).collect();
        assert_eq!((texts, news.handed_back.is_empty()), (vec!["one", "two", "three"], true));
    }

    /// Nothing else tells the runtime about one that pi refused before the stop.
    #[test]
    fn a_stop_that_gives_up_on_an_answer_hands_back_the_prompt_pi_refused_before_it() {
        let (mut fold, mut items) = (Fold::default(), Transcript::default());
        let ids = ["one", "two"].map(|text| fold.send(text, &Attachments::default())[0]["id"].clone());
        fold.apply(&mut items, &refusal(&ids[0]));
        fold.interrupt();
        fold.release_interrupt();
        assert_eq!(fold.take_news().handed_back, ["one"]);
    }

    #[test]
    fn a_pi_that_ends_leaves_the_prompts_it_refused_and_the_steers_it_had_not_read() {
        let (mut fold, mut items) = (Fold::default(), Transcript::default());
        let one = fold.send("one", &Attachments::default())[0]["id"].clone();
        fold.apply(&mut items, &answer(&one, "started"));
        fold.apply(&mut items, &json!({"type": "agent_start"}));
        for (text, listed) in [("two", json!(["two"])), ("three", json!(["two", "three"]))] {
            let id = fold.send(text, &Attachments::default())[0]["id"].clone();
            fold.apply(&mut items, &json!({"type": "queue_update", "steering": listed, "followUp": []}));
            fold.apply(&mut items, &answer(&id, "queued"));
        }
        fold.apply(&mut items, &json!({"type": "queue_update", "steering": ["three"], "followUp": []}));
        assert_eq!(fold.take_refused_at_end(), ["three"], "pi read the second one");
    }

    #[test]
    fn a_run_that_goes_hands_back_the_prompt_pi_refused() {
        let (mut fold, mut items) = (Fold::default(), Transcript::default());
        let ids = ["one", "two"].map(|text| fold.send(text, &Attachments::default())[0]["id"].clone());
        fold.apply(&mut items, &refusal(&ids[0]));
        fold.apply(&mut items, &json!({"type": "agent_start"}));
        assert_eq!(fold.take_news().handed_back, ["one"]);
    }

    #[test]
    fn the_answer_to_the_clear_keeps_what_a_stop_gave_up_on() {
        let (mut fold, mut items) = (Fold::default(), Transcript::default());
        let ids = ["one", "two"].map(|text| fold.send(text, &Attachments::default())[0]["id"].clone());
        fold.apply(&mut items, &refusal(&ids[0]));
        fold.interrupt();
        fold.release_interrupt();
        fold.apply(&mut items, &json!({"type": "response", "command": "clear_queue", "success": true, "data": {"steering": ["two"]}}));
        assert_eq!(fold.take_news().handed_back, ["one", "two"]);
    }

    /// In the queue it would go out again at once, and pi would refuse it again.
    #[test]
    fn a_prompt_pi_refuses_with_no_other_ends_its_turn_and_was_not_sent() {
        let (mut fold, mut items) = (Fold::default(), Transcript::default());
        let one = fold.send("one", &Attachments::default())[0]["id"].clone();
        assert_eq!(fold.apply(&mut items, &refusal(&one)).1, Signal::TurnDone { error: Some("no".into()) });
        let news = fold.take_news();
        assert_eq!((news.not_taken, news.handed_back.is_empty()), (vec![("one".to_owned(), "no".to_owned())], true));
    }

    #[test]
    fn a_command_an_extension_handled_ends_no_turn_that_the_next_message_starts() {
        let (mut fold, mut items) = (Fold::default(), Transcript::default());
        let ids = ["/deploy", "two"].map(|text| fold.send(text, &Attachments::default())[0]["id"].clone());
        assert_eq!(fold.apply(&mut items, &answer(&ids[0], "handled")).1, Signal::None);
        assert_eq!(fold.apply(&mut items, &refusal(&ids[1])).1, Signal::TurnDone { error: Some("no".into()) });
    }

    #[test]
    fn a_stop_right_behind_the_first_messages_waits_until_pi_answered_them() {
        let (mut fold, mut items) = (Fold::default(), Transcript::default());
        let ids = ["one", "two"].map(|text| fold.send(text, &Attachments::default())[0]["id"].clone());
        assert_eq!(kinds(&fold.interrupt()), ["clear_queue"], "pi would forget an abort that comes before the run");
        fold.apply(&mut items, &json!({"type": "queue_update", "steering": ["two"], "followUp": []}));
        assert!(fold.apply(&mut items, &answer(&ids[1], "queued")).2.is_empty());
        assert_eq!(kinds(&fold.apply(&mut items, &answer(&ids[0], "started")).2), ["clear_queue", "abort"]);
    }

    /// pi queues a steer that comes while it aborts, and starts no run for it.
    #[test]
    fn a_message_after_a_stop_goes_out_when_pi_answered_the_abort() {
        let (mut fold, mut items) = (Fold::default(), Transcript::default());
        let one = fold.send("one", &Attachments::default())[0]["id"].clone();
        fold.apply(&mut items, &answer(&one, "started"));
        fold.apply(&mut items, &json!({"type": "agent_start"}));
        assert_eq!(kinds(&fold.interrupt()), ["abort"]);
        assert!(fold.send("two", &Attachments::default()).is_empty() && fold.held_messages() == 1);
        assert!(!kinds(&fold.apply(&mut items, &json!({"type": "agent_settled", "aborted": true})).2).contains(&"prompt"));
        let out = fold.apply(&mut items, &json!({"type": "response", "command": "abort", "success": true})).2;
        assert_eq!((kinds(&out), out[0]["message"].as_str(), out[0].get("streamingBehavior")), (vec!["prompt"], Some("two"), None));
        assert_eq!(fold.held_messages(), 0);
    }

    /// pi refuses a prompt without `streamingBehavior` once a run has begun, and it can have begun one it has not announced.
    #[test]
    fn a_message_held_behind_an_unanswered_prompt_steers_its_run() {
        let mut fold = Fold { catching_up: true, ..Fold::default() };
        fold.replay_sent(&json!({"id": "prompt-1", "type": "prompt", "message": "one"}));
        assert!(fold.send("two", &Attachments::default()).is_empty());
        let out = fold.caught_up();
        let two = out.iter().find(|r| r["message"] == "two").unwrap();
        assert_eq!(two["streamingBehavior"], "steer", "{out:?}");
    }

    #[test]
    fn of_the_messages_held_in_a_replay_the_first_starts_a_run_and_the_next_one_steers_it() {
        let mut fold = Fold { catching_up: true, ..Fold::default() };
        let with_file = Attachments { files: vec!["/w/notes.md".into()], ..Attachments::default() };
        assert!(fold.send("one", &with_file).is_empty() && fold.send("two", &Attachments::default()).is_empty());
        let out = fold.caught_up();
        let prompts: Vec<&Value> = out.iter().filter(|r| r["type"] == "prompt").collect();
        assert_eq!(prompts.iter().map(|r| r["streamingBehavior"].as_str()).collect::<Vec<_>>(), [None, Some("steer")]);
        assert!(prompts[0]["message"].as_str().unwrap().contains("/w/notes.md"), "{out:?}");
    }

    /// Words a person typed that look like a `!command` run, without the mark the daemon puts before its runs, stay the person's.
    #[test]
    fn typed_words_that_look_like_a_run_stay_the_persons() {
        for typed in ["Ran `ls`\n```\nfoo\n```\n\nwhat is that?", "Ran `ls`\n```\nfoo\n```\n\n"] {
            let line = json!({"type":"message","id":"e1","parentId":null,"message":{"role":"user","content":typed,"timestamp":1}});
            let items = load(&format!("{line}\n"));
            let shown: Vec<_> = items.items.iter().map(|i| (i.id.clone(), i.kind, i.text.clone())).collect();
            assert!(items.items.iter().any(|i| i.kind == ItemKind::User && i.text == typed), "{shown:?}");
        }
    }

    /// pi's session file has a background run's start in the call's result, and its end in a message of its own.
    #[test]
    fn a_background_run_read_from_the_session_file_ended_as_its_message_says() {
        let details = |run: &str| json!({"mode": "single", "runId": run, "asyncId": run, "asyncDir": "/nowhere/async-subagent-runs/r", "results": []});
        let call = |id: &str, parent: Value, run: &str| json!({"type": "message", "id": id, "parentId": parent, "message": {"role": "toolResult", "toolCallId": id, "toolName": "subagent", "content": [], "details": details(run), "isError": false, "timestamp": 1}});
        let notice = json!({"type": "custom_message", "id": "n", "parentId": "c2", "customType": "subagent-notify", "display": false, "timestamp": "1970-01-01T00:00:00.070Z",
            "details": {"runs": [{"agent": "worker", "status": "completed", "runId": "r1"}]}});
        let items = load_entries(vec![call("c1", Value::Null, "r1"), call("c2", json!("c1"), "r2"), notice]);
        let children: Vec<_> = items.items.iter().flat_map(|item| &item.tool.as_ref().unwrap().subagents).map(|child| (child.status, child.ended_at)).collect();
        assert_eq!(children, [(SubagentStatus::Done, Some(70)), (SubagentStatus::Lost, None)]);
    }

    #[test]
    fn a_pi_session_is_titled_by_its_name_else_the_first_message() {
        let lines = [
            json!({"type": "session", "id": "p-1", "cwd": "/w/app", "timestamp": "2026-12-12T10:00:00Z"}),
            json!({"type": "message", "id": "m1", "message": {"role": "user", "content": [{"type": "text", "text": "Speed up the tests"}]}}),
            json!({"type": "message", "id": "m2", "message": {"role": "assistant", "content": [{"type": "text", "text": "ok"}]}}),
        ];
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        let row = past_summary(&text, true).unwrap();
        assert_eq!(row, Summary { id: "p-1".into(), title: "Speed up the tests".into(), turns: Some(1), branch: None, folder: Some("/w/app".into()) });
        let named = format!("{text}{}\n", json!({"type": "session_info", "name": "Test speed"}));
        assert_eq!(past_summary(&named, true).unwrap().title, "Test speed");
    }

    #[test]
    fn pi_lists_the_sessions_of_every_folder_in_scope() {
        let sessions = tempfile::tempdir().unwrap();
        for (folder, id) in [("--d-repos-app-wt-ab12cd--", "a"), ("--d-repos-other-ab12cd--", "b"), ("--work-app--", "c")] {
            let dir = sessions.path().join(folder);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("2026-12-12T10-00-00-000Z_{id}.jsonl")), "").unwrap();
        }
        let scope = Scope { folders: vec!["/work/app".into()], checkouts: vec!["/d/repos/app-wt-zzzzzz".into()] };
        let mut found: Vec<String> = Store(sessions.path().to_owned()).candidates(&scope).iter().filter_map(|p| file_id(p).map(str::to_owned)).collect();
        found.sort();
        assert_eq!(found, ["a", "c"]);
    }

    #[test]
    fn pis_default_model_comes_from_its_settings_and_is_none_without_both_fields() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(configured_model(dir.path()), None, "no settings file");
        std::fs::write(dir.path().join("settings.json"), r#"{"defaultProvider": "openai-codex"}"#).unwrap();
        assert_eq!(configured_model(dir.path()), None, "a provider alone names no model");
        std::fs::write(dir.path().join("settings.json"), r#"{"defaultProvider": "openai-codex", "defaultModel": "gpt-6.1-sol"}"#).unwrap();
        assert_eq!(configured_model(dir.path()), Some(("openai-codex".into(), "gpt-6.1-sol".into())));
    }

    #[test]
    fn an_image_goes_as_image_data_on_the_prompt_and_another_file_as_a_path_in_the_message() {
        let dir = tempfile::tempdir().unwrap();
        let shot = dir.path().join("shot.png");
        std::fs::write(&shot, [1u8, 2, 3]).unwrap();
        let mut attachments = Attachments::read(&[shot.to_string_lossy().into_owned()], true).unwrap();
        attachments.images.push("/gone/x.png".into());
        attachments.files.push("/a/n.md".into());
        let prompt = Fold::default().send("look", &attachments).remove(0);
        assert_eq!(prompt["images"], json!([{"type": "image", "data": "AQID", "mimeType": "image/png"}]));
        assert_eq!(prompt["message"], "look\n\n/gone/x.png\n/a/n.md", "a file that cannot be read goes in the text");
        assert!(Fold::default().send("hi", &Attachments::default())[0].get("images").is_none());
    }

    const TOOL: &str = "call_1|fc_1";

    fn nested(items: &Transcript) -> Vec<(&str, Option<&str>, ToolStatus, &str)> {
        items.items.iter().filter_map(|i| i.tool.as_ref().map(|t| (i.id.as_str(), t.nested_in.as_deref(), t.status, t.output.as_str()))).collect()
    }

    /// What a script that ran four calls answers with: pi keeps no more of them in its session file.
    fn script_result() -> Value {
        json!({"role": "toolResult", "toolCallId": "call_1", "toolName": "codemode", "content": [{"type": "text", "text": "4 calls"}], "isError": false, "timestamp": 20, "nestedCalls": {"complete": true, "calls": [
            {"id": "call_1/1", "name": "ls", "arguments": {"path": "src"}, "status": "ok", "durationMs": 4},
            {"id": "call_1/2", "name": "codemode", "arguments": {}, "status": "ok"},
            {"id": "call_1/2/1", "name": "read", "arguments": {"path": "gone.rs"}, "status": "error", "error": "no such file"},
            {"id": "call_1/3", "name": "bash", "argumentsBytes": 90000, "status": "unfinished"},
        ]}})
    }

    #[test]
    fn a_call_that_a_tool_made_names_its_caller_live_and_ends_with_it() {
        let mut items = Transcript::default();
        let mut fold = Fold::default();
        let start = |id: &str, name: &str, caller: Value| json!({"type": "tool_execution_start", "toolCallId": id, "toolName": name, "args": {}, "parentToolCallId": caller});
        for record in [
            start("call_1", "codemode", Value::Null),
            start("call_1/1", "ls", json!("call_1")),
            json!({"type": "tool_execution_end", "toolCallId": "call_1/1", "toolName": "ls", "parentToolCallId": "call_1", "result": {"content": [{"type": "text", "text": "a.rs"}]}, "isError": false}),
            start("call_1/3", "bash", json!("call_1")),
            json!({"type": "tool_execution_end", "toolCallId": "call_1", "toolName": "codemode", "result": {"content": [{"type": "text", "text": "4 calls"}]}, "isError": false}),
        ] {
            fold.apply(&mut items, &record);
        }
        assert_eq!(nested(&items)[2], ("call_1/3", Some("call_1"), ToolStatus::Running, ""));
        let (changed, ..) = fold.apply(&mut items, &json!({"type": "message_end", "message": script_result()}));
        assert_eq!(changed, ["call_1", "call_1/2", "call_1/2/1", "call_1/3"], "the call that is known and over stays as it was");
        assert_eq!(nested(&items)[..3], [("call_1", None, ToolStatus::Done, "4 calls"), ("call_1/1", Some("call_1"), ToolStatus::Done, "a.rs"), ("call_1/3", Some("call_1"), ToolStatus::Lost, "")]);
    }

    #[test]
    fn a_call_that_a_tool_makes_goes_after_its_callers_rows_whatever_came_since() {
        let mut items = Transcript::default();
        let mut fold = Fold::default();
        let mut start = |items: &mut Transcript, id: &str, caller: Value| {
            fold.apply(items, &json!({"type": "tool_execution_start", "toolCallId": id, "toolName": "codemode", "args": {}, "parentToolCallId": caller}));
        };
        start(&mut items, "a", Value::Null);
        start(&mut items, "b", Value::Null);
        start(&mut items, "a/1", json!("a"));
        items.entry("u", || new_item("u", ItemKind::User));
        for (id, caller) in [("b/1", "b"), ("a/1/1", "a/1"), ("a/2", "a"), ("a/1/2", "a/1"), ("x/1", "x")] {
            start(&mut items, id, json!(caller));
        }
        let order: Vec<&str> = items.items.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(order, ["a", "a/1", "a/1/1", "a/1/2", "a/2", "b", "b/1", "u", "x/1"], "a call whose caller is not here goes last");
        assert!(order.iter().all(|id| items.get(id).unwrap().id == *id), "the index follows");
    }

    #[test]
    fn a_session_file_gives_back_the_calls_a_tool_made_and_another_agent_gets_none_of_them() {
        let entries = [
            json!({"type": "session", "id": "p-1"}),
            json!({"type": "message", "id": "a", "parentId": null, "message": {"role": "assistant", "content": [{"type": "toolCall", "id": "call_1", "name": "codemode", "arguments": {}}], "stopReason": "toolUse", "timestamp": 10}}),
            json!({"type": "message", "id": "b", "parentId": "a", "message": script_result()}),
        ];
        let items = load_entries(entries.to_vec());
        assert_eq!(
            nested(&items),
            [
                ("call_1", None, ToolStatus::Done, "4 calls"),
                ("call_1/1", Some("call_1"), ToolStatus::Done, ""),
                ("call_1/2", Some("call_1"), ToolStatus::Done, ""),
                ("call_1/2/1", Some("call_1/2"), ToolStatus::Failed, "no such file"),
                ("call_1/3", Some("call_1"), ToolStatus::Lost, ""),
            ]
        );
        assert_eq!(items.items[1].tool.as_ref().unwrap().input, json!({"path": "src"}));
        let steps = |items: &[Item]| super::super::write::steps(items).len();
        assert_eq!(steps(&items.items), steps(&items.items[..1]), "the model saw only the call it made");
    }

    #[test]
    fn a_retry_says_which_try_it_is_until_the_model_answers_and_leaves_no_error() {
        let mut items = Transcript::default();
        let mut fold = Fold::default();
        let mut apply = |record: Value| {
            let (_, signal, _) = fold.apply(&mut items, &record);
            (fold.doing().map(str::to_owned), signal)
        };
        let failed = json!({"type": "message_end", "message": {"role": "assistant", "content": [], "stopReason": "error", "errorMessage": "overloaded", "timestamp": 1}});
        let retry = json!({"type": "auto_retry_start", "attempt": 2, "maxAttempts": 5, "delayMs": 4000, "errorMessage": "overloaded"});
        let answer = json!({"type": "message_start", "message": {"role": "assistant", "content": [], "timestamp": 2}});
        apply(failed.clone());
        assert_eq!(apply(retry.clone()).0.as_deref(), Some("Retrying 2 of 5"));
        assert_eq!(apply(json!({"type": "agent_start"})).0.as_deref(), Some("Retrying 2 of 5"), "the model has not answered yet");
        assert_eq!(apply(answer).0, None);
        apply(json!({"type": "message_end", "message": {"role": "assistant", "content": [{"type": "text", "text": "ok"}], "stopReason": "stop", "timestamp": 2}}));
        apply(json!({"type": "auto_retry_end", "success": true, "attempt": 2}));
        assert_eq!(apply(json!({"type": "agent_settled", "aborted": false})).1, Signal::TurnDone { error: None }, "the try that failed is over");

        apply(failed);
        apply(retry);
        assert_eq!(apply(json!({"type": "auto_retry_end", "success": false, "attempt": 5, "finalError": "still overloaded"})).0, None);
        assert_eq!(apply(json!({"type": "agent_settled", "aborted": false})).1, Signal::TurnDone { error: Some("still overloaded".into()) });
    }

    #[test]
    fn a_compaction_is_one_divider_live_and_from_the_session_file() {
        let mut fold = Fold::default();
        let mut items = load_entries(vec![json!({"type": "compaction", "id": "c", "parentId": null, "summary": "They fixed the limiter.", "firstKeptEntryId": "c", "tokensBefore": 1200})]);
        let [divider] = &items.items[..] else { panic!("one divider: {:?}", items.items) };
        assert_eq!((divider.kind, divider.event.as_ref().map(|e| e.kind.clone()), divider.text.as_str()), (ItemKind::Event, Some(EventKind::Compacted), "They fixed the limiter."));
        let mut end = |result: Value| {
            fold.apply(&mut items, &json!({"type": "compaction_start", "reason": "threshold"}));
            assert_eq!(fold.doing(), Some("Compacting the conversation"));
            fold.apply(&mut items, &json!({"type": "compaction_end", "reason": "threshold", "result": result, "aborted": false, "willRetry": false}));
            assert_eq!(fold.doing(), None);
            items.items.len()
        };
        assert_eq!(end(json!({"summary": "They fixed the limiter.", "firstKeptEntryId": "b", "tokensBefore": 1200})), 1, "the live record of the same compaction");
        assert_eq!(end(Value::Null), 1, "one that failed or was stopped");
        assert_eq!(end(json!({"summary": "They fixed the limiter.", "firstKeptEntryId": "x", "tokensBefore": 3400})), 2, "a later one");
    }

    /// pi sends no `compaction_end` for an entry that an extension's boundary handler returned.
    #[test]
    fn a_compaction_that_an_extension_appended_is_the_same_divider_live_and_from_the_session_file() {
        let entry = json!({"type": "compaction", "id": "c", "parentId": null, "summary": "They fixed the limiter.", "firstKeptEntryId": "c", "tokensBefore": 1200});
        let appended = |entry: &Value| json!({"type": "entry_appended", "entry": entry});
        let mut items = load_entries(vec![entry.clone()]);
        Fold::default().apply(&mut items, &appended(&entry));
        assert_eq!(items.items.len(), 1, "the file already has it");
        let live = run(&[appended(&entry), appended(&json!({"type": "custom", "customType": "x", "data": {"summary": "no compaction"}}))]).0;
        assert_eq!(live.items.iter().map(|i| (&i.id, i.text.as_str())).collect::<Vec<_>>(), [(&items.items[0].id, "They fixed the limiter.")]);
    }

    #[test]
    fn a_message_sent_again_after_a_compaction_leaves_no_error() {
        let failed = json!({"type": "message_end", "message": {"role": "assistant", "content": [], "stopReason": "error", "errorMessage": "context is full", "timestamp": 1}});
        let end = |retry: bool| json!({"type": "compaction_end", "reason": "overflow", "result": {"summary": "s", "tokensBefore": 1}, "aborted": false, "willRetry": retry});
        let settled = json!({"type": "agent_settled", "aborted": false});
        assert_eq!(run(&[failed.clone(), end(true), settled.clone()]).1[2], Signal::TurnDone { error: None });
        assert_eq!(run(&[failed, end(false), settled]).1[2], Signal::TurnDone { error: Some("context is full".into()) });
    }

    #[test]
    fn a_call_in_a_message_that_failed_never_runs() {
        let message = |stop: &str| json!({"type": "message_end", "message": {"role": "assistant", "content": [{"type": "toolCall", "id": "t", "name": "bash", "arguments": {}}], "stopReason": stop, "timestamp": 1}});
        let status = |stop: &str| run(&[message(stop)]).0.items[0].tool.as_ref().unwrap().status;
        assert_eq!([status("toolUse"), status("error"), status("aborted")], [ToolStatus::Running, ToolStatus::Lost, ToolStatus::Lost]);
    }

    #[test]
    fn a_model_and_thinking_level_come_from_the_flags_the_file_and_the_replies() {
        assert_eq!(command_choice("pi --model openai/gpt-6 --thinking high"), (Some("openai/gpt-6".to_owned()), Some("high".to_owned())));
        assert_eq!(with_choice("pi --model a/b --x", Some("c/d"), Some("low")), "pi --x --model c/d --thinking low");
        let file = [
            json!({"type": "model_change", "provider": "a", "modelId": "b"}),
            json!({"type": "thinking_level_change", "thinkingLevel": "high"}),
            json!({"type": "model_change", "provider": "c", "modelId": "d"}),
        ]
        .map(|r| r.to_string())
        .join("\n");
        assert_eq!(session_choice(&file), (Some("c/d".to_owned()), Some("high".to_owned())));

        let mut fold = Fold::default();
        let mut items = Transcript::default();
        fold.apply(&mut items, &json!({"type": "response", "command": "get_state", "success": true, "data": {"model": {"provider": "a", "id": "b"}, "thinkingLevel": "low"}}));
        let models = json!({"models": [
            {"provider": "a", "id": "b", "name": "B", "reasoning": true, "thinkingLevelMap": {"minimal": null, "xhigh": "x"}},
            {"provider": "a", "id": "plain", "name": "Plain", "reasoning": false}
        ]});
        fold.apply(&mut items, &json!({"type": "response", "command": "get_available_models", "success": true, "data": models}));
        assert_eq!((fold.news.model.as_deref(), fold.news.effort.as_deref()), (Some("a/b"), Some("low")));
        let list = fold.news.models.take().unwrap();
        assert_eq!(list[0].efforts, ["off", "low", "medium", "high", "xhigh"]);
        assert_eq!((list[1].value.as_str(), list[1].efforts.is_empty()), ("a/plain", true));
        let sent = fold.choose(Some("a/plain"), Some("off"));
        assert_eq!((sent[0]["type"].clone(), sent[0]["modelId"].clone(), sent[1]["level"].clone()), (json!("set_model"), json!("plain"), json!("off")));
    }

    #[test]
    fn get_commands_lists_skills_and_commands_run_with_a_slash() {
        let data = json!({"commands": [
            {"name": "fix-tests", "description": "Fix failing tests", "source": "prompt"},
            {"name": "skill:review", "description": "Review", "source": "skill"},
        ]});
        let commands = commands_of(&data);
        assert_eq!((commands[0].insert.as_str(), commands[0].kind.as_str()), ("/fix-tests", "command"));
        assert_eq!((commands[1].insert.as_str(), commands[1].kind.as_str()), ("/skill:review", "skill"));
    }

    fn run(records: &[Value]) -> (Transcript, Vec<Signal>, Vec<Value>) {
        let mut items = Transcript::default();
        let mut fold = Fold::default();
        let mut signals = Vec::new();
        let mut replies = Vec::new();
        for record in records {
            let (_, signal, reply) = fold.apply(&mut items, record);
            signals.push(signal);
            replies.extend(reply);
        }
        (items, signals, replies)
    }

    /// The records pi 1.7.0 wrote for "run `echo hi > a.txt`, then reply", trimmed to the fields this reads.
    fn exchange() -> Vec<Value> {
        let call = json!({"type":"toolCall","id":TOOL,"name":"bash","arguments":{"command":"echo hi > a.txt"}});
        vec![
            json!({"id":"prompt-1","type":"response","command":"prompt","success":true,"data":{"disposition":"started"}}),
            json!({"type":"agent_start"}),
            json!({"type":"turn_start"}),
            json!({"type":"message_start","message":{"role":"user","content":[{"type":"text","text":"run it"}],"timestamp":100}}),
            json!({"type":"message_end","message":{"role":"user","content":[{"type":"text","text":"run it"}],"timestamp":100}}),
            json!({"type":"message_start","message":{"role":"assistant","content":[],"stopReason":"pending","timestamp":108}}),
            json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_start","contentIndex":0,"id":TOOL,"toolName":"bash"}}),
            json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_delta","contentIndex":0,"delta":"{\""}}),
            json!({"type":"message_update","assistantMessageEvent":{"type":"toolcall_end","contentIndex":0,"toolCall":call}}),
            json!({"type":"message_end","message":{"role":"assistant","content":[call],"stopReason":"toolUse","timestamp":108}}),
            json!({"type":"tool_execution_start","toolCallId":TOOL,"toolName":"bash","args":{"command":"echo hi > a.txt"}}),
            json!({"type":"extension_ui_request","id":"s1","method":"setStatus","statusKey":"shells"}),
            json!({"type":"tool_execution_end","toolCallId":TOOL,"toolName":"bash","result":{"content":[{"type":"text","text":"(no output)"}]},"isError":false}),
            json!({"type":"message_end","message":{"role":"toolResult","toolCallId":TOOL,"toolName":"bash","content":[{"type":"text","text":"(no output)"}],"isError":false,"timestamp":2419}}),
            json!({"type":"turn_end"}),
            json!({"type":"message_start","message":{"role":"assistant","content":[],"stopReason":"pending","timestamp":2423}}),
            json!({"type":"message_update","assistantMessageEvent":{"type":"text_start","contentIndex":0}}),
            json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"Created "}}),
            json!({"type":"message_update","assistantMessageEvent":{"type":"text_end","contentIndex":0,"content":"Created `a.txt`."}}),
            json!({"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"Created `a.txt`."}],"stopReason":"stop","timestamp":2423}}),
            json!({"type":"agent_end","messages":[]}),
            json!({"type":"agent_settled","aborted":false}),
        ]
    }

    #[test]
    fn a_run_with_a_tool_folds_into_a_tool_and_an_answer() {
        let (items, signals, replies) = run(&exchange());
        let kinds: Vec<ItemKind> = items.items.iter().map(|i| i.kind).collect();
        assert_eq!(kinds, [ItemKind::Tool, ItemKind::Assistant], "the person's message is the runtime's to add, not the echo's");
        let tool = items.items[0].tool.as_ref().unwrap();
        assert_eq!((items.items[0].id.as_str(), tool.name.as_str(), tool.status, tool.output.as_str()), (TOOL, "bash", ToolStatus::Done, "(no output)"));
        assert_eq!(tool.input["command"], "echo hi > a.txt");
        assert_eq!((items.items[1].id.as_str(), items.items[1].text.as_str(), items.items[1].streaming), ("m2423:0", "Created `a.txt`.", false));
        assert_eq!(signals.last(), Some(&Signal::TurnDone { error: None }));
        let start = signals.iter().position(|s| *s == Signal::TurnBegan);
        assert_eq!(start, Some(1), "the run's start begins the turn: {signals:?}");
        assert!(signals.iter().enumerate().all(|(i, s)| Some(i) == start || i == signals.len() - 1 || *s == Signal::None), "only the start and the settle move the turn: {signals:?}");
        assert_eq!(replies, [session_stats()], "a status line needs no answer; the settle asks how full the context is");
    }

    #[test]
    fn a_skill_the_person_ran_reads_back_as_its_row_with_the_markdown_inside() {
        let mut items = Transcript::default();
        let skill = "<skill name=\"wrap\" location=\"/home/me/.pi/agent/skills/wrap/SKILL.md\">\n# Wrap\n\nCommit and push.\n</skill>\n\nship it";
        message_end(&mut items, &json!({"role": "user", "timestamp": 5, "content": [{"type": "text", "text": skill}]}), true, false);
        message_end(&mut items, &json!({"role": "user", "timestamp": 6, "content": [{"type": "text", "text": "and then?"}]}), true, false);
        let (row, plain) = (&items.items[0], &items.items[1]);
        let event = row.event.as_ref().unwrap();
        assert_eq!((row.kind, event.kind, event.summary.as_str(), row.text.as_str()), (ItemKind::Event, EventKind::Skill, "/skill:wrap ship it", "# Wrap\n\nCommit and push."));
        assert_eq!((plain.kind, plain.text.as_str()), (ItemKind::User, "and then?"), "other messages stay the person's");
    }

    #[test]
    fn streamed_text_grows_one_item_until_its_block_ends() {
        let mut items = Transcript::default();
        let mut fold = Fold::default();
        fold.apply(&mut items, &json!({"type":"message_start","message":{"role":"assistant","content":[],"timestamp":7}}));
        for delta in ["Hel", "lo"] {
            fold.apply(&mut items, &json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":1,"delta":delta}}));
        }
        assert_eq!((items.items.len(), items.items[0].id.as_str(), items.items[0].text.as_str(), items.items[0].streaming), (1, "m7:1", "Hello", true));
        fold.apply(&mut items, &json!({"type":"message_update","assistantMessageEvent":{"type":"text_end","contentIndex":1,"content":"Hello."}}));
        assert_eq!((items.items[0].text.as_str(), items.items[0].streaming), ("Hello.", false));
    }

    #[test]
    fn a_failed_model_call_is_reported_when_the_run_settles_and_an_abort_is_not() {
        let failed = json!({"type":"message_end","message":{"role":"assistant","content":[],"stopReason":"error","errorMessage":"429 rate limited","timestamp":1}});
        let (_, signals, _) = run(&[failed.clone(), json!({"type":"agent_settled","aborted":false})]);
        assert_eq!(signals[1], Signal::TurnDone { error: Some("429 rate limited".into()) });
        let (_, signals, _) = run(&[failed, json!({"type":"agent_settled","aborted":true})]);
        assert_eq!(signals[1], Signal::TurnDone { error: None });
        let (_, signals, _) = run(&[json!({"type":"response","command":"prompt","success":false,"error":"No model selected"})]);
        assert_eq!(signals[0], Signal::TurnDone { error: Some("No model selected".into()) });
    }

    #[test]
    fn select_confirm_and_input_dialogs_ask_and_the_answer_goes_back_as_pi_expects() {
        let mut fold = Fold::default();
        let mut items = Transcript::default();
        let dialogs = [
            json!({"type":"extension_ui_request","id":"d1","method":"select","title":"Allow rm?","options":["Allow","Block"],"timeout":10000}),
            json!({"type":"extension_ui_request","id":"d2","method":"confirm","title":"Clear?","message":"All is lost."}),
            json!({"type":"extension_ui_request","id":"d3","method":"input","title":"Name","placeholder":"x"}),
        ];
        let mut held = Vec::new();
        for dialog in &dialogs {
            let (changed, signal, replies) = fold.apply(&mut items, dialog);
            let id = dialog["id"].as_str().unwrap();
            assert_eq!((changed, signal, replies.len()), (vec![format!("dialog-{id}")], Signal::Asking { request: id.into(), tool: format!("dialog-{id}") }, 0));
            let call = items.get(&format!("dialog-{id}")).unwrap().tool.as_ref().unwrap();
            assert_eq!((call.name.as_str(), call.status, call.request.as_deref()), ("ask_person", ToolStatus::Asking, Some(id)));
            held.push(fold.held_for(id, call.input.clone()));
        }
        let question = |id: &str| items.get(id).unwrap().tool.as_ref().unwrap().input["questions"][0].clone();
        assert_eq!((question("dialog-d1")["options"][1]["label"].clone(), question("dialog-d1")["isOther"].clone()), (json!("Block"), json!(false)));
        assert_eq!((question("dialog-d2")["question"].clone(), question("dialog-d2")["options"][0]["label"].clone()), (json!("Clear?\n\nAll is lost."), json!("Yes")));
        assert_eq!((question("dialog-d3")["options"].clone(), question("dialog-d3")["isOther"].clone()), (json!([]), json!(true)));
        let pick = |text: &str| BTreeMap::from([("answer".to_owned(), vec![text.to_owned()])]);
        assert_eq!(fold.answer("d1", &held[0], true, None, Some(&pick("Block")), None), json!({"type":"extension_ui_response","id":"d1","value":"Block"}));
        assert_eq!(fold.answer("d2", &held[1], true, None, Some(&pick("No")), None), json!({"type":"extension_ui_response","id":"d2","confirmed":false}));
        assert_eq!(fold.answer("d2", &held[1], true, None, Some(&pick("Yes")), None)["confirmed"], true);
        assert_eq!(fold.answer("d3", &held[2], true, None, Some(&pick("Ada")), None)["value"], "Ada");
        assert_eq!(fold.answer("d3", &held[2], false, None, None, None), json!({"type":"extension_ui_response","id":"d3","cancelled":true}));
    }

    #[test]
    fn an_editor_asks_for_several_lines_and_its_text_goes_back_as_written() {
        let mut fold = Fold::default();
        let mut items = Transcript::default();
        let (_, signal, replies) = fold.apply(&mut items, &json!({"type":"extension_ui_request","id":"e1","method":"editor","title":"Edit","prefill":"one\n  two\n"}));
        assert_eq!((signal, replies.len()), (Signal::Asking { request: "e1".into(), tool: "dialog-e1".into() }, 0));
        let input = items.get("dialog-e1").unwrap().tool.as_ref().unwrap().input.clone();
        let question = &input["questions"][0];
        assert_eq!((&question["multiline"], &question["prefill"], &question["isOther"]), (&json!(true), &json!("one\n  two\n"), &json!(true)));
        let held = fold.held_for("e1", input);
        for text in ["one\n\n  three\n", ""] {
            let answers = BTreeMap::from([("answer".to_owned(), vec![text.to_owned()])]);
            assert_eq!(fold.answer("e1", &held, true, None, Some(&answers), None), json!({"type":"extension_ui_response","id":"e1","value":text}));
        }
    }

    #[test]
    fn a_notice_is_a_row_and_statuses_and_widgets_are_news() {
        let mut fold = Fold::default();
        let mut items = Transcript::default();
        let mut ask = |more: Value| {
            let mut record = json!({"type":"extension_ui_request","id":"u1"});
            record.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            let (changed, signal, replies) = fold.apply(&mut items, &record);
            assert_eq!((signal, replies.len()), (Signal::None, 0), "{record}");
            (changed, fold.take_news().extension_ui)
        };
        assert_eq!(ask(json!({"method":"notify","message":"Blocked","notifyType":"warning"})), (vec!["notice-u1".to_owned()], vec![]));
        assert_eq!(ask(json!({"method":"setStatus","statusKey":"ci","statusText":"green"})).1, [super::super::ExtensionUi::Status { key: "ci".into(), text: Some("green".into()) }]);
        assert_eq!(ask(json!({"method":"setWidget","widgetKey":"todo","widgetLines":["a","b"]})).1, [super::super::ExtensionUi::Widget { key: "todo".into(), text: Some("a\nb".into()) }]);
        for ignored in
            [json!({"method":"setTitle","title":"pi"}), json!({"method":"set_editor_text","text":"mine now"}), json!({"method":"setWidget","widgetKey":"subagent-async","widgetLines":["{}"]})]
        {
            assert_eq!(ask(ignored), (vec![], vec![]));
        }
        let rows: Vec<(ItemKind, &str)> = items.items.iter().map(|i| (i.kind, i.text.as_str())).collect();
        assert_eq!(rows, [(ItemKind::Notice, "Warning: Blocked")]);
    }

    #[test]
    fn only_a_dialog_with_a_time_expires_and_a_stop_then_sends_no_cancel_for_it() {
        let mut fold = Fold::default();
        let mut items = Transcript::default();
        let mut wait = |timeout: Value| {
            fold.apply(&mut items, &json!({"type":"extension_ui_request","id":"d1","method":"input","title":"Name","timeout":timeout}));
            let held = fold.held_for("d1", items.get("dialog-d1").unwrap().tool.as_ref().unwrap().input.clone());
            fold.waits_for_ms(&held)
        };
        assert_eq!((wait(json!(250)), wait(json!(0)), wait(Value::Null)), (Some(250), None, None));
        assert!(!fold.at_rest());
        fold.closed("d1");
        assert!(fold.at_rest());
        assert_eq!(fold.interrupt().len(), 1, "the abort only");
    }

    #[test]
    fn a_stop_closes_the_card_of_a_dialog_in_a_run_and_of_one_between_runs() {
        for running in [true, false] {
            let mut fold = Fold::default();
            let mut items = Transcript::default();
            if running {
                fold.apply(&mut items, &json!({"type":"agent_start"}));
            }
            fold.apply(&mut items, &json!({"type":"extension_ui_request","id":"d1","method":"confirm","title":"Go?"}));
            fold.interrupt();
            let (changed, signal, _) = fold.apply(&mut items, &json!({"type":"response","command":"abort","success":true}));
            let ended = if running { fold.apply(&mut items, &json!({"type":"agent_settled","aborted":true})) } else { (changed, signal, vec![]) };
            assert_eq!((ended.0, ended.1), (vec!["dialog-d1".to_owned()], Signal::TurnDone { error: None }), "running: {running}");
            let tool = items.get("dialog-d1").unwrap().tool.as_ref().unwrap();
            assert_eq!((tool.status, tool.request.as_deref()), (ToolStatus::Denied, None));
        }
    }

    #[test]
    fn an_interrupt_cancels_the_dialogs_still_open_also_after_a_settle() {
        let mut fold = Fold::default();
        let mut items = Transcript::default();
        fold.apply(&mut items, &json!({"type":"extension_ui_request","id":"d1","method":"input","title":"Name"}));
        let out = fold.interrupt();
        assert_eq!(out[0]["type"], "abort", "nothing of the person's waits in pi, so its queue stays");
        assert_eq!(out[1], json!({"type":"extension_ui_response","id":"d1","cancelled":true}));
        fold.apply(&mut items, &json!({"type":"extension_ui_request","id":"d2","method":"input","title":"Name"}));
        fold.apply(&mut items, &json!({"type":"agent_settled","aborted":false}));
        assert!(!fold.at_rest(), "pi still waits for the answer");
        assert_eq!(fold.interrupt()[1]["id"], "d2");
    }

    #[test]
    fn a_stop_clears_the_queue_only_while_pi_holds_a_message_of_the_person() {
        let mut fold = Fold::default();
        let mut items = Transcript::default();
        let types = |records: Vec<Value>| records.iter().map(|r| r["type"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        let held = |texts: &[&str]| json!({"type":"queue_update","steering":texts,"followUp":["an extension's follow-up"]});
        fold.apply(&mut items, &json!({"type":"agent_start"}));
        fold.apply(&mut items, &held(&["an extension's"]));
        assert_eq!(types(fold.interrupt()), ["abort"], "none of these is the person's");
        let aborted = json!({"type":"response","command":"abort","success":true});
        fold.apply(&mut items, &aborted);
        let id = fold.send("/tidy", &Attachments::default())[0]["id"].clone();
        fold.apply(&mut items, &held(&["an extension's", "Tidy the diff."]));
        fold.apply(&mut items, &json!({"id":id,"type":"response","command":"prompt","success":true,"data":{"disposition":"queued"}}));
        assert_eq!(types(fold.interrupt()), ["clear_queue", "abort"], "the template is the person's, written out");
        fold.apply(&mut items, &held(&["an extension's"]));
        assert_eq!(types(fold.interrupt()), ["abort"], "pi delivered it");
        (0..2).for_each(|_| drop(fold.apply(&mut items, &aborted)));
        let id = fold.send("two", &Attachments::default())[0]["id"].clone();
        fold.apply(&mut items, &held(&["an extension's", "two"]));
        fold.apply(&mut items, &json!({"id":id,"type":"response","command":"prompt","success":true}));
        assert_eq!(types(fold.interrupt()), ["clear_queue", "abort"], "pi before 0.99 does not say that it queued one");
    }

    #[test]
    fn a_steer_pi_queues_after_the_release_is_still_the_persons() {
        let mut fold = Fold::default();
        let mut items = Transcript::default();
        let types = |records: Vec<Value>| records.iter().map(|r| r["type"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        fold.apply(&mut items, &json!({"type":"agent_start"}));
        let id = fold.send("two", &Attachments::default())[0]["id"].clone();
        assert_eq!(types(fold.interrupt()), ["clear_queue"]);
        assert_eq!(types(fold.release_interrupt()), ["clear_queue", "abort"]);
        fold.apply(&mut items, &json!({"type":"queue_update","steering":["two"],"followUp":[]}));
        fold.apply(&mut items, &json!({"id":id,"type":"response","command":"prompt","success":true,"data":{"disposition":"queued"}}));
        assert_eq!(types(fold.interrupt()), ["clear_queue", "abort"]);
    }

    #[test]
    fn only_a_run_that_ktrlrs_own_abort_ended_counts_as_stopped() {
        let mut fold = Fold::default();
        let mut items = Transcript::default();
        let mut settled = |fold: &mut Fold, aborted: bool| {
            fold.apply(&mut items, &json!({"type":"agent_start"}));
            fold.apply(&mut items, &json!({"type":"agent_settled","aborted":aborted}));
            fold.take_news().stopped
        };
        let answered = json!({"type":"response","command":"abort","success":true});
        assert!(!settled(&mut fold, true), "an extension's abort");
        fold.interrupt();
        fold.apply(&mut Transcript::default(), &answered);
        assert!(!settled(&mut fold, true), "a stop on an idle pi ended no run");
        fold.interrupt();
        assert!(!settled(&mut fold, false), "this run ended before pi read the abort");
        assert!(settled(&mut fold, true), "so the abort ended the next one");
        fold.apply(&mut Transcript::default(), &answered);
        assert!(!settled(&mut fold, true), "the abort is used up");
    }

    #[test]
    fn pi_is_asked_how_full_its_context_is_after_each_run_and_its_answer_is_the_news() {
        let mut fold = Fold::default();
        let mut items = Transcript::default();
        assert!(fold.start().iter().any(|r| r["type"] == "get_session_stats"));
        let (_, _, replies) = fold.apply(&mut items, &json!({"type": "agent_settled"}));
        assert_eq!(replies.iter().map(|r| r["type"].clone()).collect::<Vec<_>>(), [json!("get_session_stats")]);
        let stats = |tokens: Value| json!({"type": "response", "command": "get_session_stats", "success": true, "data": {"contextUsage": {"tokens": tokens, "contextWindow": 200000, "percent": 30}}});
        fold.apply(&mut items, &stats(json!(60000)));
        let news = fold.take_news();
        assert_eq!((news.context_used, news.context_window, news.context_cleared), (Some(60000), Some(200000), false));
        fold.apply(&mut items, &stats(Value::Null));
        let news = fold.take_news();
        assert!(news.context_cleared, "pi has no count right after a compaction");
        assert!(news.conversation_left.is_none(), "a compaction stays in the conversation, so a share of it goes on");
    }

    fn commands(names: &[(&str, &str)]) -> Value {
        let list: Vec<Value> = names.iter().map(|(name, source)| json!({"name": name, "source": source})).collect();
        json!({"id": "commands-1", "type": "response", "command": "get_commands", "success": true, "data": {"commands": list}})
    }

    /// A pi in a turn with the background run "r" of call "c".
    fn with_a_background_run() -> (Fold, Transcript) {
        let (mut fold, mut items) = (Fold::default(), Transcript::default());
        let details = json!({"mode": "single", "runId": "r", "asyncId": "r", "asyncDir": "/nowhere/async-subagent-runs/r", "results": []});
        for record in [
            commands(&[("subagents-stop", "extension")]),
            json!({"type": "agent_start"}),
            json!({"type": "tool_execution_start", "toolCallId": "c", "toolName": "subagent", "args": {"agent": "worker", "task": "Find it"}}),
            json!({"type": "tool_execution_end", "toolCallId": "c", "toolName": "subagent", "result": {"content": [], "details": details}, "isError": false}),
        ] {
            fold.apply(&mut items, &record);
        }
        (fold, items)
    }

    #[test]
    fn a_stop_of_a_subagent_ends_no_turn_and_is_nobodys_message() {
        for answer in [json!({"success": true, "data": {"disposition": "handled"}}), json!({"success": false, "error": "no such command"})] {
            for running in [true, false] {
                let (mut fold, mut items) = with_a_background_run();
                if !running {
                    fold.apply(&mut items, &json!({"type": "agent_settled", "aborted": false}));
                }
                let sent = fold.stop_subagents(&items, "c", Some("0")).unwrap();
                assert_eq!((sent.len(), &sent[0]["type"], &sent[0]["message"]), (1, &json!("prompt"), &json!("/subagents-stop r")));
                assert_eq!((fold.message_text(&sent[0]), sent[0].get("streamingBehavior")), (None, None));
                let mut record = json!({"id": sent[0]["id"], "type": "response", "command": "prompt"});
                record.as_object_mut().unwrap().extend(answer.as_object().unwrap().clone());
                let (changed, signal, replies) = fold.apply(&mut items, &record);
                assert_eq!((signal, replies.len(), fold.running), (Signal::None, 0, running));
                assert!(fold.take_news().taken.is_empty());
                assert_eq!(changed.len(), usize::from(answer["success"] == false), "a failure is a notice");

                let mut later = Fold::default();
                assert_eq!(later.replay_sent(&sent[0]), None);
                assert_eq!(later.apply(&mut items, &record).1, Signal::None, "a daemon that takes pi over knows its stops");
                later.apply(&mut items, &commands(&[("subagents-stop", "extension")]));
                assert_ne!(later.stop_subagents(&items, "c", Some("0")).unwrap()[0]["id"], sent[0]["id"]);
                let again = fold.stop_subagents(&items, "c", Some("0")).unwrap().len();
                assert_eq!(again, usize::from(answer["success"] == false), "only a stop that failed can be sent again at once");
            }
        }
    }

    #[test]
    fn a_second_stop_waits_until_the_first_was_refused_or_the_subagent_ended() {
        let (mut fold, mut items) = with_a_background_run();
        let answer = |id: &Value| json!({"id": id, "type": "response", "command": "prompt", "success": true, "data": {"disposition": "handled"}});
        let refusal = json!({"type": "extension_ui_request", "id": "n", "method": "notify", "message": "No running run was found", "notifyType": "error"});
        let first = fold.stop_subagents(&items, "c", Some("0")).unwrap();
        assert!(fold.stop_subagents(&items, "c", Some("0")).unwrap().is_empty());
        fold.apply(&mut items, &refusal);
        fold.apply(&mut items, &answer(&first[0]["id"]));
        let second = fold.stop_subagents(&items, "c", None).unwrap();
        assert_eq!(second.len(), 1, "the first was refused");
        fold.apply(&mut items, &answer(&second[0]["id"]));
        fold.apply(&mut items, &refusal);
        assert!(fold.stop_subagents(&items, "c", Some("0")).unwrap().is_empty(), "pi took it, and the row closes later");
        assert!(fold.stop_subagents(&items, "c", None).unwrap().is_empty());
        let notice = |status: &str| json!({"type": "message_end", "message": {"role": "custom", "customType": "subagent-notify", "timestamp": 9, "details": {"runs": [{"agent": "worker", "status": status, "runId": "r"}]}}});
        fold.apply(&mut items, &notice("paused"));
        let snapshot = json!({"kind": "pi-subagents.async-status-snapshot", "version": 1, "runs": [{"id": "r", "kind": "subagent", "state": "running", "children": []}]});
        fold.apply(&mut items, &json!({"type": "extension_ui_request", "method": "setWidget", "widgetKey": "subagent-async", "widgetLines": [format!("PI_SUBAGENT_ASYNC_JSON:{snapshot}")]}));
        assert_eq!(fold.stop_subagents(&items, "c", Some("0")).unwrap().len(), 1, "it goes on again");
    }

    #[test]
    fn a_stop_that_ended_nothing_can_be_sent_again_after_a_wait() {
        for answered in [true, false] {
            let (mut fold, mut items) = with_a_background_run();
            let first = fold.stop_subagents(&items, "c", Some("0")).unwrap();
            let answer = json!({"id": first[0]["id"], "type": "response", "command": "prompt", "success": true, "data": {"disposition": "handled"}});
            if answered {
                fold.apply(&mut items, &answer);
            }
            assert!(fold.stop_subagents(&items, "c", None).unwrap().is_empty(), "it can still be on its way");
            fold.stops[0].asked_at = Instant::now().checked_sub(STOP_WAIT).unwrap();
            let second = fold.stop_subagents(&items, "c", Some("0")).unwrap();
            assert_eq!(second.len(), 1, "answered: {answered}");
            assert_ne!(first[0]["id"], second[0]["id"]);
            fold.apply(&mut items, &answer);
            assert!(fold.stop_subagents(&items, "c", Some("0")).unwrap().is_empty(), "a late answer to the first says nothing of the second");
        }
    }

    /// pi answers a command that threw as handled, after a record of its own that says what went wrong.
    #[test]
    fn a_stop_command_that_throws_was_refused_and_says_why() {
        let (mut fold, mut items) = with_a_background_run();
        let first = fold.stop_subagents(&items, "c", Some("0")).unwrap();
        let threw = |command: &str| json!({"type": "extension_error", "extensionPath": format!("command:{command}"), "event": "command", "error": "boom"});
        assert!(fold.apply(&mut items, &threw("deploy")).0.is_empty(), "not the stop");
        let (changed, signal, _) = fold.apply(&mut items, &threw("subagents-stop"));
        assert_eq!((changed.len(), signal), (1, Signal::None));
        assert_eq!(items.get(&changed[0]).unwrap().text, "pi did not stop the subagent: boom");
        fold.apply(&mut items, &json!({"id": first[0]["id"], "type": "response", "command": "prompt", "success": true, "data": {"disposition": "handled"}}));
        assert_eq!(fold.stop_subagents(&items, "c", Some("0")).unwrap().len(), 1);
    }

    /// pi runs the commands of several stops at once, so all can be refused before it answers the first.
    #[test]
    fn stops_that_were_refused_together_can_all_be_sent_again() {
        let (mut fold, mut items) = (Fold::default(), Transcript::default());
        let children = json!([{"childId": "a", "runId": "r1", "state": "running"}, {"childId": "b", "runId": "r2", "state": "running"}]);
        let details = json!({"mode": "workflow", "runId": "w", "results": [], "workflow": {"trace": []}, "workflowChildren": {"children": children}});
        for record in [
            commands(&[("subagents-stop", "extension")]),
            json!({"type": "agent_start"}),
            json!({"type": "tool_execution_start", "toolCallId": "c", "toolName": "subagent", "args": {}}),
            json!({"type": "tool_execution_update", "toolCallId": "c", "toolName": "subagent", "partialResult": {"content": [], "details": details}}),
        ] {
            fold.apply(&mut items, &record);
        }
        let sent = fold.stop_subagents(&items, "c", None).unwrap();
        assert_eq!(sent.len(), 2);
        for id in ["n1", "n2"] {
            fold.apply(&mut items, &json!({"type": "extension_ui_request", "id": id, "method": "notify", "message": "No running run was found", "notifyType": "error"}));
        }
        for stop in &sent {
            fold.apply(&mut items, &json!({"id": stop["id"], "type": "response", "command": "prompt", "success": true, "data": {"disposition": "handled"}}));
        }
        let again = fold.stop_subagents(&items, "c", None).unwrap();
        assert_eq!(again.len(), 2);

        let threw = json!({"type": "extension_error", "extensionPath": "command:subagents-stop", "event": "command", "error": "boom"});
        let said = [(); 2].map(|()| fold.apply(&mut items, &threw).0);
        assert!(said[0].len() == 1 && said[1].len() == 1 && said[0] != said[1], "each says why: {said:?}");
        // A pi that starts again counts its stops from the start, over the same conversation.
        let mut restarted = Fold { requests: fold.requests - 2, ..Fold::default() };
        restarted.apply(&mut items, &commands(&[("subagents-stop", "extension")]));
        let fresh = restarted.stop_subagents(&items, "c", None).unwrap();
        assert!(fresh.iter().all(|stop| items.get(&format!("notice-{}", stop["id"].as_str().unwrap())).is_none()), "{fresh:?}");
        let later = restarted.apply(&mut items, &threw).0;
        assert!(later.len() == 1 && !said.contains(&later), "a notice of its own: {later:?}");
    }

    #[test]
    fn only_a_command_of_an_extension_stops_a_subagent() {
        let (mut fold, mut items) = with_a_background_run();
        assert_eq!(fold.can_stop_subagent(&items, "c", "0"), Ok(()));
        for list in [commands(&[]), commands(&[("subagents-stop", "prompt"), ("subagents-stop", "skill")])] {
            fold.apply(&mut items, &list);
            assert!(fold.can_stop_subagent(&items, "c", "0").is_err() && fold.stop_subagents(&items, "c", None).is_err(), "pi would send it to the model");
        }
        fold.extension_commands = None;
        assert!(fold.can_stop_subagent(&items, "c", "0").is_err(), "pi has not listed any yet");
        assert_eq!(fold.caught_up()[0]["type"], "get_commands");
        fold.apply(&mut items, &commands(&[("subagents-stop", "extension")]));
        let typed = fold.send("/reload-extensions", &Attachments::default());
        let (_, _, replies) = fold.apply(&mut items, &json!({"id": typed[0]["id"], "type": "response", "command": "prompt", "success": true, "data": {"disposition": "handled"}}));
        assert!(replies.iter().any(|reply| reply["type"] == "get_commands"), "a command can add another");
    }

    /// The two messages that the package's stop command leaves in the conversation.
    #[test]
    fn what_a_stop_leaves_in_the_conversation_is_no_row() {
        let (mut fold, mut items) = with_a_background_run();
        let details =
            |mode: &str, results: Value| json!({"requestId": "q", "result": {"content": [{"type": "text", "text": "Stop requested for async run r."}], "details": {"mode": mode, "results": results}}});
        let said = [details("single", json!([{"agent": "subagent", "task": "", "index": 0, "exitCode": 0}])), details("management", json!([]))];
        for (at, details) in said.iter().enumerate() {
            let message = json!({"role": "custom", "customType": "subagent-slash-result", "content": "Running subagent...", "display": true, "details": details, "timestamp": at});
            assert!(fold.apply(&mut items, &json!({"type": "message_end", "message": message})).0.is_empty());
        }
        let entries = said.iter().enumerate().map(|(at, details)| json!({"type": "custom_message", "id": format!("e{at}"), "parentId": at.checked_sub(1).map(|at| format!("e{at}")), "customType": "subagent-slash-result", "content": "x", "display": true, "details": details}));
        let file: String = entries.map(|entry| format!("{entry}\n")).collect();
        assert!(load(&file).items.is_empty(), "nor when it is read back");
    }

    #[test]
    fn a_prompt_during_a_run_steers_it() {
        let mut fold = Fold::default();
        let first = fold.send("first", &Attachments::default()).remove(0);
        assert!(first.get("streamingBehavior").is_none());
        fold.apply(&mut Transcript::default(), &answer(&first["id"], "started"));
        fold.apply(&mut Transcript::default(), &json!({"type":"agent_start"}));
        let second = fold.send("second", &Attachments::default()).remove(0);
        assert_eq!(second["streamingBehavior"], "steer");
        assert_eq!(fold.steer(), Steer::Native);
        fold.apply(&mut Transcript::default(), &answer(&second["id"], "queued"));
        fold.apply(&mut Transcript::default(), &json!({"type":"agent_settled","aborted":false}));
        assert!(fold.send("third", &Attachments::default())[0].get("streamingBehavior").is_none());
    }

    #[test]
    fn a_stop_behind_an_unanswered_steer_holds_its_abort_until_pi_answered() {
        let mut items = Transcript::default();
        let types = |records: Vec<Value>| records.iter().map(|r| r["type"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        let steered = |items: &mut Transcript| {
            let mut fold = Fold::default();
            fold.apply(items, &json!({"type":"agent_start"}));
            let ids: Vec<Value> = ["one", "two"].iter().map(|text| fold.send(text, &Attachments::default())[0]["id"].clone()).collect();
            (fold, ids)
        };
        let queued = |id: &Value| json!({"id":id,"type":"response","command":"prompt","success":true,"data":{"disposition":"queued"}});
        let (mut fold, ids) = steered(&mut items);
        fold.apply(&mut items, &json!({"type":"queue_update","steering":["one"],"followUp":[]}));
        assert_eq!(types(fold.interrupt()), ["clear_queue"]);
        assert!(fold.apply(&mut items, &queued(&ids[0])).2.is_empty());
        assert_eq!(types(fold.apply(&mut items, &queued(&ids[1])).2), ["clear_queue", "abort"]);
        assert_eq!(types(fold.interrupt()), ["clear_queue", "abort"], "every steer is answered");

        let (mut fold, _) = steered(&mut items);
        fold.interrupt();
        assert_eq!(types(fold.interrupt()), ["clear_queue", "abort"], "a second stop does not wait");

        let (mut fold, _) = steered(&mut items);
        assert!(fold.release_interrupt().is_empty(), "no stop waits");
        fold.interrupt();
        assert_eq!(types(fold.release_interrupt()), ["clear_queue", "abort"]);
        assert_eq!(types(fold.interrupt()), ["abort"], "a steer pi never answers holds one stop, not the next");
    }

    #[test]
    fn a_restarted_daemon_knows_the_steer_pi_has_not_answered() {
        let steer = json!({"id":"prompt-7","type":"prompt","message":"two","streamingBehavior":"steer"});
        let mut fold = Fold::default();
        fold.replay_sent(&steer);
        assert_eq!(fold.send("three", &Attachments::default())[0]["id"], "prompt-8", "an id pi already has would answer the wrong prompt");
        let mut fold = Fold::default();
        fold.replay_sent(&steer);
        assert_eq!(fold.interrupt().len(), 1, "the abort waits for the answer");
    }

    #[test]
    fn a_stop_that_still_waits_does_not_abort_the_next_turn() {
        let mut fold = Fold::default();
        let mut items = Transcript::default();
        fold.apply(&mut items, &json!({"type":"agent_start"}));
        let steer = fold.send("one", &Attachments::default())[0]["id"].clone();
        assert_eq!(fold.interrupt().len(), 1);
        fold.apply(&mut items, &json!({"type":"agent_settled","aborted":false}));
        assert!(fold.send("two", &Attachments::default()).is_empty());
        assert_eq!(kinds(&fold.apply(&mut items, &answer(&steer, "started")).2), ["abort"], "the message from before the stop");
        fold.apply(&mut items, &json!({"type":"agent_settled","aborted":true}));
        let (_, _, replies) = fold.apply(&mut items, &json!({"type":"response","command":"abort","success":true}));
        assert_eq!((replies.len(), replies[0]["message"].as_str()), (1, Some("two")), "{replies:?}");
    }

    #[test]
    fn a_message_pi_shows_or_never_queues_is_taken() {
        let mut fold = Fold::default();
        let mut items = Transcript::default();
        fold.apply(&mut items, &json!({"type":"message_start","message":{"role":"user","content":[{"type":"text","text":"look"},{"type":"image"}],"timestamp":1}}));
        assert_eq!(fold.take_news().taken, ["look"]);
        fold.apply(&mut items, &json!({"type":"message_end","message":{"role":"user","content":"look","timestamp":1}}));
        assert!(fold.take_news().taken.is_empty(), "once per message");
        let id = fold.send("/deploy", &Attachments::default())[0]["id"].clone();
        fold.apply(&mut items, &json!({"id":id,"type":"response","command":"prompt","success":true,"data":{"disposition":"handled"}}));
        assert_eq!(fold.take_news().taken, ["/deploy"]);
        let id = fold.send("/refused", &Attachments::default())[0]["id"].clone();
        fold.apply(&mut items, &json!({"id":id,"type":"response","command":"prompt","success":false,"error":"no model"}));
        let news = fold.take_news();
        assert_eq!((news.taken.len(), news.not_taken), (0, vec![("/refused".to_owned(), "no model".to_owned())]));
    }

    #[test]
    fn the_messages_pi_hands_back_are_the_news_and_an_extensions_follow_ups_are_not() {
        let mut fold = Fold::default();
        let mut items = Transcript::default();
        fold.apply(&mut items, &json!({"id":"clear-1","type":"response","command":"clear_queue","success":true,"data":{"steering":["one","two"],"followUp":["from an extension"]}}));
        assert_eq!(fold.take_news().handed_back, ["one", "two"]);
        fold.apply(&mut items, &json!({"id":"clear-2","type":"response","command":"clear_queue","success":false,"error":"Unknown command: clear_queue"}));
        assert!(fold.take_news().handed_back.is_empty(), "a pi without the command");
    }

    #[test]
    fn a_session_file_loads_the_branch_that_ends_at_its_last_entry_with_the_live_ids() {
        let line = |v: Value| format!("{v}\n");
        let mut file = String::new();
        file += &line(json!({"type":"session","version":3,"id":"conv","cwd":"/w"}));
        file += &line(json!({"type":"message","id":"a","parentId":null,"message":{"role":"system","content":"","timestamp":1}}));
        file += &line(json!({"type":"message","id":"b","parentId":"a","message":{"role":"user","content":[{"type":"text","text":"first try"}],"timestamp":2}}));
        file += &line(json!({"type":"message","id":"c","parentId":"b","message":{"role":"assistant","content":[{"type":"text","text":"abandoned"}],"timestamp":3}}));
        file += &line(json!({"type":"message","id":"d","parentId":"a","message":{"role":"user","content":"run it","timestamp":100}}));
        file += &line(
            json!({"type":"message","id":"e","parentId":"d","message":{"role":"assistant","content":[{"type":"thinking","thinking":"plan"},{"type":"toolCall","id":TOOL,"name":"bash","arguments":{"command":"ls"}}],"timestamp":108}}),
        );
        file += &line(
            json!({"type":"message","id":"f","parentId":"e","message":{"role":"toolResult","toolCallId":TOOL,"toolName":"bash","content":[{"type":"text","text":"a.txt"}],"isError":false,"timestamp":2419}}),
        );
        file += &line(json!({"type":"message","id":"g","parentId":"f","message":{"role":"assistant","content":[{"type":"text","text":"One file."}],"timestamp":2423}}));
        file += &line(json!({"type":"label","id":"h","parentId":"g","targetId":"d","label":"x"}));
        file += "not json\n";
        let items = load(&file);
        let rows: Vec<(&str, ItemKind, &str)> = items.items.iter().map(|i| (i.id.as_str(), i.kind, i.text.as_str())).collect();
        assert_eq!(rows, [("u100", ItemKind::User, "run it"), ("m108:0", ItemKind::Thinking, "plan"), (TOOL, ItemKind::Tool, ""), ("m2423:0", ItemKind::Assistant, "One file.")]);
        let tool = items.items[2].tool.as_ref().unwrap();
        assert_eq!((tool.status, tool.output.as_str()), (ToolStatus::Done, "a.txt"));
    }

    #[test]
    fn a_history_ending_in_a_tool_call_with_no_result_settles_with_nothing_pending() {
        let line = |v: Value| format!("{v}\n");
        let mut file = line(json!({"type":"message","id":"a","parentId":null,"message":{"role":"user","content":"go","timestamp":1}}));
        file +=
            &line(json!({"type":"message","id":"b","parentId":"a","message":{"role":"assistant","content":[{"type":"toolCall","id":TOOL,"name":"bash","arguments":{"command":"ls"}}],"timestamp":2}}));
        let items = load(&file);
        let tool = items.items.last().and_then(|i| i.tool.as_ref()).unwrap();
        assert_eq!((tool.status, tool.request.as_deref()), (ToolStatus::Done, None));
        assert!(items.items.iter().all(|i| !i.streaming));
    }

    /// pi-subagents 0.90.0, one child in the foreground, trimmed.
    fn child_update(id: &str) -> Value {
        json!({"type":"tool_execution_update","toolCallId":id,"toolName":"subagent","partialResult":{"content":[],"details":{"mode":"single","runId":"r1","results":[],
               "progress":[{"index":0,"agent":"worker","sessionName":"worker: Find it","status":"running","tokens":110}]}}})
    }

    #[test]
    fn a_stop_ends_the_children_of_the_call_it_ends_and_a_failure_fails_them() {
        for (stop, want) in [(true, SubagentStatus::Stopped), (false, SubagentStatus::Failed)] {
            let (mut fold, mut items) = (Fold::default(), Transcript::default());
            fold.apply(&mut items, &json!({"type":"agent_start"}));
            fold.apply(&mut items, &json!({"type":"tool_execution_start","toolCallId":"c1","toolName":"subagent","args":{"agent":"worker","task":"Find it","async":false}}));
            fold.apply(&mut items, &child_update("c1"));
            assert_eq!(items.get("c1").unwrap().tool.as_ref().unwrap().subagents[0].status, SubagentStatus::Running);
            if stop {
                fold.interrupt();
            }
            fold.apply(
                &mut items,
                &json!({"type":"tool_execution_end","toolCallId":"c1","toolName":"subagent","result":{"content":[{"type":"text","text":"Operation aborted"}],"details":{}},"isError":true}),
            );
            let tool = items.get("c1").unwrap().tool.as_ref().unwrap();
            assert_eq!((tool.status, tool.subagents[0].status), (ToolStatus::Failed, want), "stop: {stop}");
        }
    }

    #[test]
    fn a_replayed_stop_still_stops_the_children() {
        let sent = Fold::default().interrupt();
        let (mut fold, mut items) = (Fold::default(), Transcript::default());
        fold.apply(&mut items, &json!({"type":"agent_start"}));
        fold.apply(&mut items, &json!({"type":"tool_execution_start","toolCallId":"c1","toolName":"subagent","args":{"agent":"worker","task":"Find it","async":false}}));
        fold.apply(&mut items, &child_update("c1"));
        for record in &sent {
            fold.replay_sent(record);
        }
        fold.apply(
            &mut items,
            &json!({"type":"tool_execution_end","toolCallId":"c1","toolName":"subagent","result":{"content":[{"type":"text","text":"Operation aborted"}],"details":{}},"isError":true}),
        );
        let child = &items.get("c1").unwrap().tool.as_ref().unwrap().subagents[0];
        assert_eq!((child.status, child.error.as_deref()), (SubagentStatus::Stopped, None));
    }

    #[test]
    fn a_session_file_shows_the_children_of_a_finished_call() {
        let line = |id: &str, parent: Value, message: Value| json!({"type":"message","id":id,"parentId":parent,"message":message}).to_string();
        let text = [
            line("a", Value::Null, json!({"role":"assistant","content":[{"type":"toolCall","id":"c1","name":"subagent","arguments":{"agent":"worker"}}],"timestamp":1})),
            line(
                "b",
                json!("a"),
                json!({"role":"toolResult","toolCallId":"c1","toolName":"subagent","isError":false,"content":[{"type":"text","text":"pong"}],"timestamp":2,
                "details":{"mode":"single","runId":"r1","results":[{"index":0,"agent":"worker","exitCode":0,"sessionName":"worker: Find it"}]}}),
            ),
        ]
        .join("\n");
        let items = load(&text);
        let child = &items.get("c1").unwrap().tool.as_ref().unwrap().subagents[0];
        assert_eq!((child.title.as_str(), child.status), ("Find it", SubagentStatus::Done));
    }

    #[test]
    fn images_in_a_message_or_a_tool_result_are_refs() {
        let line = |v: Value| format!("{v}\n");
        let mut file = String::new();
        file += &line(json!({"type":"message","id":"a","parentId":null,"message":{"role":"user","content":[{"type":"image","data":"AAAA","mimeType":"image/png"}],"timestamp":1}}));
        file +=
            &line(json!({"type":"message","id":"b","parentId":"a","message":{"role":"assistant","content":[{"type":"toolCall","id":TOOL,"name":"read","arguments":{"path":"a.png"}}],"timestamp":2}}));
        file += &line(
            json!({"type":"message","id":"c","parentId":"b","message":{"role":"toolResult","toolCallId":TOOL,"toolName":"read","content":[{"type":"text","text":"Read image"},{"type":"image","data":"BBBB","mimeType":"image/jpeg"}],"isError":false,"timestamp":3}}),
        );
        let items = load(&file);
        assert_eq!(items.items[0].images[0].media_type, "image/png", "a message of only an image is kept");
        let shown = &items.items[1].images[0];
        assert_eq!(items.images.source(&shown.id).unwrap().read(), Ok(("image/jpeg".into(), "BBBB".into())));
    }

    #[test]
    fn lines_name_the_conversation_the_same_way_in_both_views() {
        assert_eq!(line("pi --approve", "c1"), "pi --approve --session-id c1 --mode rpc");
        assert_eq!(Adapter.terminal_line("pi", "c1"), "pi --session-id c1");
    }

    #[test]
    fn a_profiles_own_conversation_flags_never_reach_ktrlrs() {
        let drop = |line: &str| driver().without_selectors(line);
        assert_eq!(drop("pi --continue --x"), "pi --x");
        assert_eq!(drop("pi -c"), "pi");
        assert_eq!(drop("pi --resume --x"), "pi --x");
        assert_eq!(drop("pi -r abc"), "pi abc", "pi's resume takes no value, so a word after it is a message");
        assert_eq!(drop("pi --session-id abc --x"), "pi --x");
        assert_eq!(drop("pi --session=abc --x"), "pi --x");
        assert_eq!(drop("pi --session abc"), "pi");
        assert_eq!(drop("pi --name -c --x"), "pi --name -c --x", "an option's value is not a flag");
        assert_eq!(drop("pi --system-prompt \"a -c b\" -r"), "pi --system-prompt \"a -c b\"");
        assert_eq!(drop("pi -- --continue"), "pi -- --continue");
        assert_eq!(line("pi --continue", "c1"), "pi --session-id c1 --mode rpc");
        assert_eq!(Adapter.terminal_line("pi -c", "c1"), "pi --session-id c1");
    }

    #[test]
    fn the_newest_session_leaves_out_the_ones_held_elsewhere() {
        let sessions = tempfile::tempdir().unwrap();
        let folder = sessions.path().join("--work--");
        std::fs::create_dir_all(&folder).unwrap();
        let older = folder.join("2026-12-01T00-00-00Z_p1.jsonl");
        std::fs::write(&older, "").unwrap();
        std::fs::File::options().write(true).open(&older).unwrap().set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(30)).unwrap();
        std::fs::write(folder.join("2026-12-01T00-00-10Z_p2.jsonl"), "").unwrap();
        let store = Store(sessions.path().to_owned());
        let epoch = std::time::UNIX_EPOCH;
        assert_eq!(store.newest("/work", epoch, &[]).as_deref(), Some("p2"));
        assert_eq!(store.newest("/work", epoch, &["p2".to_owned()]).as_deref(), Some("p1"));
        assert_eq!(store.newest("/work", epoch, &["p1".to_owned(), "p2".to_owned()]), None);
        assert!(store.has(Some("/work"), "p1") && !store.has(Some("/work"), "p3") && store.has(None, "p3"));
        assert_eq!(store.file("/work", "p1"), Some(older));
        assert_eq!(store.history("/work", "p3"), HistoryMeta::default());
    }

    #[test]
    fn a_session_file_is_found_by_its_folders_name_or_in_any_folder() {
        let sessions = tempfile::tempdir().unwrap();
        let named = sessions.path().join("--work-my.repo--");
        std::fs::create_dir_all(&named).unwrap();
        std::fs::write(named.join("2026-12-07T07-13-19-218Z_c1.jsonl"), "").unwrap();
        assert_eq!(session_file(sessions.path(), "/work/my.repo", "c1"), Some(named.join("2026-12-07T07-13-19-218Z_c1.jsonl")));
        let other = sessions.path().join("--private-work--");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("2026-12-07T08-00-00-000Z_c2.jsonl"), "").unwrap();
        assert_eq!(session_file(sessions.path(), "/work", "c2"), Some(other.join("2026-12-07T08-00-00-000Z_c2.jsonl")));
        assert_eq!(session_file(sessions.path(), "/work", "c3"), None);
        assert_eq!(newest_session(sessions.path(), "/work/my.repo", std::time::UNIX_EPOCH, &[]).as_deref(), Some("c1"));
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        assert_eq!(newest_session(sessions.path(), "/work/my.repo", later, &[]), None, "a session from before ktrlr's is not its own");
    }

    #[test]
    fn a_slash_run_still_has_its_row_when_read_from_the_session_file() {
        let details = json!({"mode": "single", "runId": "r", "asyncId": "r", "asyncDir": "/nowhere/async-subagent-runs/r", "results": []});
        let slash = json!({"type": "custom_message", "id": "s", "parentId": Value::Null, "customType": "subagent-slash-result", "display": false,
            "timestamp": "1970-01-01T00:00:00.010Z", "details": {"requestId": "q", "result": {"content": [], "details": details}}});
        let items = load_entries(vec![slash]);
        let rows = items.items.iter().filter_map(|item| item.tool.as_ref()).flat_map(|tool| &tool.subagents).count();
        assert_eq!(rows, 1, "the run that no call started is gone after a history read");
    }

    #[test]
    fn a_slash_run_read_from_the_session_file_keeps_its_row() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("async-subagent-runs").join("w");
        std::fs::create_dir_all(&folder).unwrap();
        let status = json!({"runId": "w", "mode": "single", "state": "running", "pid": std::process::id(), "steps": [{"agent": "delegate", "status": "running"}]});
        std::fs::write(folder.join("status.json"), status.to_string()).unwrap();
        let details = json!({"mode": "workflow", "runId": "w", "asyncId": "w", "asyncDir": folder.to_str().unwrap(), "results": []});
        let entry = json!({"type": "custom_message", "id": "a", "parentId": null, "customType": "subagent-slash-result", "content": "", "display": false,
            "details": {"requestId": "q", "result": {"content": [], "details": details}}, "timestamp": "2026-12-24T00:00:00.000Z"});
        let mut items = load_entries(vec![entry]);
        background::look_up(&mut items);
        let open = items.items.iter().filter_map(|item| item.tool.as_ref()).flat_map(|tool| &tool.subagents).filter(|child| child.status.open()).count();
        assert_eq!(open, 1, "the slash run that still works has no row after a restart without pi");
    }

    #[test]
    fn a_detached_subagent_is_still_at_work_after_the_result_message() {
        let details = json!({"mode": "single", "runId": "r", "results": [{"index": 0, "agent": "delegate", "exitCode": -2, "detached": true}]});
        let (items, _, _) = run(&[
            json!({"type": "tool_execution_start", "toolCallId": "c", "toolName": "subagent", "args": {"agent": "delegate", "async": false}}),
            json!({"type": "tool_execution_end", "toolCallId": "c", "toolName": "subagent", "result": {"content": [], "details": details}, "isError": false}),
            // pi sends the same result again as a message, as in explore2/detach.out.
            json!({"type": "message_end", "message": {"role": "toolResult", "toolCallId": "c", "toolName": "subagent", "content": [], "details": details, "isError": false, "timestamp": 1}}),
        ]);
        assert_eq!(items.get("c").unwrap().tool.as_ref().unwrap().subagents[0].status, SubagentStatus::Running);
    }
}
