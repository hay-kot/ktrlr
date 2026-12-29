//! claude's structured mode: `claude -p --input-format stream-json --output-format stream-json`.
//! The wire is JSONL both ways. Tested against claude 2.1.337; the records this reads are the
//! ones the Agent SDK reads, and anything else is skipped, so a newer claude degrades to fewer items.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use ::workspaces::driver::{self, Conversation, Driver};
use ktrlr_ops::agent::conversation::{
    BackgroundStatus, BackgroundTask, CommandChoice, EventKind, HarnessEvent, ImageRef, Item, ItemKind, ModeInfo, ModelChoice, Steer, TodoStep, ToolCall, ToolKind, ToolStatus,
};
use ktrlr_proto::RpcError;
use serde_json::{Value, json};

use super::adapter::{self, AgentAdapter, Fold as FoldApi, MAX_OUTPUT, ModeRow, clip, describe_mode, item};
use super::attachments::Attachments;

use super::history::{Scope, Summary};
use super::store::{HistoryMeta, TranscriptStore};
use super::{Agent, Dropped, Inner, Left, MESSAGE_ID, ModelNews, REQUESTS, Refused, RefusedPick, Settings, Signal, Slot, Transcript, skills};

/// The flags that put claude in its structured mode. `--permission-prompt-tool stdio` sends a tool that needs
/// permission to us as a `can_use_tool` control request instead of denying it.
pub(crate) const STRUCTURED_FLAGS: &str = "-p --input-format stream-json --output-format stream-json --verbose --include-partial-messages --include-hook-events --permission-prompt-tool stdio";

/// claude's tool that ends plan mode. Its approval picks the mode claude goes on in.
const PLAN_EXIT_TOOL: &str = "ExitPlanMode";

/// The longest tool output an item keeps. A build log or a file read can be megabytes; the item is for reading at a glance.

/// The line that runs `agent` (the session's claude command) in structured mode on conversation `id`.
pub(crate) fn line(agent: &str, id: &str, resume: bool) -> String {
    let conversation = if resume { Conversation::Resume(id) } else { Conversation::New(id) };
    super::built_line(driver(), agent, conversation, &super::words(STRUCTURED_FLAGS))
}

fn driver() -> &'static Driver {
    driver::built_in("claude").expect("the claude driver ships")
}

/// claude's permission modes (`claude --help`; `manual` is its other name for `default`).
pub(crate) const MODES: &[&str] = &["default", "acceptEdits", "plan", "auto", "dontAsk", "bypassPermissions"];

const MODE_ROWS: &[ModeRow] = &[
    ("default", "Default", "asks before edits and commands", true, false),
    ("acceptEdits", "Accept edits", "edits files without asking", true, false),
    ("plan", "Plan", "reads and plans, changes nothing", true, false),
    ("auto", "Auto", "decides when to ask", false, false),
    ("dontAsk", "Don't ask", "denies what it would ask about", false, false),
    ("bypassPermissions", "Bypass permissions", "never asks", false, true),
];

const SKIP: &str = "--dangerously-skip-permissions";
const ALLOW_SKIP: &str = "--allow-dangerously-skip-permissions";

/// The mode a claude command line starts in, when its flags name one.
pub(crate) fn command_mode(command: &str) -> Option<String> {
    let words: Vec<&str> = command.split_whitespace().collect();
    let named = words.iter().enumerate().find_map(|(i, w)| match *w {
        "--permission-mode" => words.get(i + 1).map(|m| m.trim_matches(['\'', '"']).to_owned()),
        _ => w.strip_prefix("--permission-mode=").map(|m| m.trim_matches(['\'', '"']).to_owned()),
    });
    named.map(|m| if m == "manual" { "default".to_owned() } else { m }).or_else(|| words.contains(&SKIP).then(|| "bypassPermissions".to_owned()))
}

/// The mode the conversation was last in, and the byte offset where its line ends: claude writes it on every message and on each change.
fn transcript_mode_at(text: &str) -> Option<(String, u64)> {
    let mut end = 0;
    let mut last = None;
    for line in text.split_inclusive('\n') {
        end += line.len() as u64;
        if line.contains("\"permissionMode\"")
            && let Some(mode) = serde_json::from_str::<Value>(line.trim_end()).ok().and_then(|record| record["permissionMode"].as_str().map(str::to_owned))
        {
            last = Some((mode, end));
        }
    }
    last
}

/// `command` with its permission flags replaced by `mode`. A structured process also gets `--allow-dangerously-skip-permissions`,
/// which only makes bypass reachable: without it claude refuses a later `set_permission_mode` to bypass. A terminal gets it
/// when the command had it or skipped permissions, so Shift+Tab still reaches bypass there.
pub(crate) fn with_mode(command: &str, mode: Option<&str>, structured: bool) -> String {
    let allowed = command.split_whitespace().any(|w| w == SKIP || w == ALLOW_SKIP) || mode == Some("bypassPermissions") || structured;
    let mut line = match mode {
        Some(mode) => format!("{} --permission-mode {mode}", super::without_flags(command, &["--permission-mode"], &[SKIP, ALLOW_SKIP])),
        None => super::without_flags(command, &[], &[ALLOW_SKIP]),
    };
    if allowed {
        line.push(' ');
        line.push_str(ALLOW_SKIP);
    }
    line
}

pub(crate) fn set_mode(request_id: &str, mode: &str) -> Value {
    json!({ "type": "control_request", "request_id": request_id, "request": { "subtype": "set_permission_mode", "mode": mode } })
}

/// The request id prefix of `set_permission_mode` requests, so their error replies find their way to the view.
const MODE_REQUEST: &str = "mode-";

/// The request id prefix of `set_model` requests, so their error replies find their way to the view.
const MODEL_REQUEST: &str = "model-";

/// The request id prefix of `interrupt` requests, so their replies tell which turn a stop ended.
const INTERRUPT_REQUEST: &str = "interrupt-";

/// The request id prefix of the `initialize` request, whose reply lists the models.
pub(crate) const INITIALIZE_REQUEST: &str = "init-";

pub(crate) fn initialize(request_id: &str) -> Value {
    json!({ "type": "control_request", "request_id": request_id, "request": { "subtype": "initialize" } })
}

pub(crate) fn set_model(request_id: &str, model: &str) -> Value {
    json!({ "type": "control_request", "request_id": request_id, "request": { "subtype": "set_model", "model": model } })
}

/// The model and effort a claude command line starts with.
pub(crate) fn command_choice(command: &str) -> (Option<String>, Option<String>) {
    (super::flag_value(command, &["--model"]), super::flag_value(command, &["--effort"]))
}

/// `command` with `--model` and `--effort` set to the given values; a missing one leaves the command's own.
pub(crate) fn with_choice(command: &str, model: Option<&str>, effort: Option<&str>) -> String {
    super::with_flag_values(command, &[("--model", &["--model"], model), ("--effort", &["--effort"], effort)])
}

/// The model the conversation last ran on: the resolved id on its newest assistant record. claude writes
/// `<synthetic>` on the records it makes itself.
pub(crate) fn transcript_model(text: &str) -> Option<String> {
    text.lines().rev().filter(|l| l.contains("\"model\"")).find_map(|line| {
        let record = serde_json::from_str::<Value>(line).ok()?;
        let model = record["message"]["model"].as_str()?;
        (record["type"] == "assistant" && !model.starts_with('<')).then(|| model.to_owned())
    })
}

/// The models in the reply to `initialize`: the current ones, then the older ones claude marks `overflow` stay out
/// because a short menu is the point of the chip.
fn models_of(response: &Value) -> Vec<ModelChoice> {
    response["models"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m["overflow"] != true)
        .filter_map(|m| {
            let value = m["value"].as_str()?.to_owned();
            let efforts = if m["supportsEffort"] == true { m["supportedEffortLevels"].as_array().into_iter().flatten().filter_map(|e| e.as_str().map(str::to_owned)).collect() } else { Vec::new() };
            // claude names the model an alias runs only in its description: "Opus 5.5 · Best for everyday, complex tasks"
            // for `default` ("Default (recommended)").
            let label = m["displayName"].as_str().unwrap_or(&value).to_owned();
            let runs = m["description"].as_str().and_then(|d| d.split_once(" \u{b7} ")).map(|(name, _)| name.trim().to_owned()).filter(|name| !name.is_empty() && !label.contains(name.as_str()));
            Some(ModelChoice { label, resolved: m["resolvedModel"].as_str().map(str::to_owned), value, efforts, runs })
        })
        .collect()
}

/// The commands `initialize` lists are the ones claude runs in stream-json mode: its built-ins (`/compact`, `/context`)
/// and its skills. MCP prompts (`server:prompt (MCP)`) stay out: none of their spellings ran as a command under
/// stream-json (claude 2.1.337); the model got them as plain text. `__` names are claude's own internals.
fn commands_of(response: &Value) -> Vec<CommandChoice> {
    response["commands"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let name = c["name"].as_str()?;
            if name.starts_with("__") || name.ends_with("(MCP)") {
                return None;
            }
            let description = c["description"].as_str().unwrap_or_default();
            let description = c["descriptionEnding"].as_str().and_then(|end| description.strip_suffix(end)).unwrap_or(description);
            Some(CommandChoice {
                name: name.to_owned(),
                description: description.trim().to_owned(),
                hint: c["argumentHint"].as_str().filter(|h| !h.is_empty()).map(str::to_owned),
                kind: if c["builtin"] == true { "command" } else { "skill" }.to_owned(),
                insert: format!("/{name}"),
            })
        })
        .collect()
}

/// The paths go in the prompt text, as claude's own paste and drop put them; claude reads an image from a path.
pub(crate) fn user_message(text: &str, attachments: &Attachments) -> Value {
    json!({ "type": "user", "message": { "role": "user", "content": attachments.in_text(text) } })
}

/// Stops background task `task`; claude answers with the task's `task_notification`.
pub(crate) fn stop_task(request_id: &str, task: &str) -> Value {
    json!({ "type": "control_request", "request_id": request_id, "request": { "subtype": "stop_task", "task_id": task } })
}

/// Without `cancel_queued` claude runs the messages that wait in it as soon as the stopped turn is over, which leaves no time to take them
/// back. It drops what it has when it reads this, and nothing that comes later. An older claude ignores the field.
pub(crate) fn interrupt(request_id: &str) -> Value {
    json!({ "type": "control_request", "request_id": request_id, "request": { "subtype": "interrupt", "cancel_queued": true } })
}

/// `answers` fill AskUserQuestion's input the way claude's own prompt does: each question's text to its labels,
/// joined with ", ". `mode` goes with an allow as claude's own plan approval sends it ("Yes, and auto-accept edits"):
/// a `setMode` permission update, so the mode changes with the allow and no later record races it.
pub(crate) fn answer(request_id: &str, input: &Value, allow: bool, message: Option<&str>, answers: Option<&std::collections::BTreeMap<String, Vec<String>>>, mode: Option<&str>) -> Value {
    let mut response = if let Some(answers) = answers {
        let mut input = input.clone();
        input["answers"] = answers.iter().map(|(question, picked)| (question.clone(), Value::String(picked.join(", ")))).collect::<serde_json::Map<_, _>>().into();
        json!({ "behavior": "allow", "updatedInput": input })
    } else if allow {
        json!({ "behavior": "allow", "updatedInput": input })
    } else {
        json!({ "behavior": "deny", "message": message.filter(|m| !m.trim().is_empty()).unwrap_or("The person declined this tool call.") })
    };
    if let Some(mode) = mode.filter(|_| response["behavior"] == "allow") {
        response["updatedPermissions"] = json!([{ "type": "setMode", "mode": mode, "destination": "session" }]);
    }
    json!({ "type": "control_response", "response": { "subtype": "success", "request_id": request_id, "response": response } })
}

/// claude's config folder: `CLAUDE_CONFIG_DIR`, else `~/.claude`.
pub(crate) fn config_dir_from_env() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR").filter(|dir| !dir.is_empty()).map(PathBuf::from).or_else(|| std::env::home_dir().map(|home| home.join(".claude")))
}

/// claude's folder for a working folder's conversations: every character that is not a letter, a digit or `-` becomes `-`.
fn project_dir_name(cwd: &str) -> String {
    cwd.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' }).collect()
}

/// The folder claude files conversations under for working folder `cwd`. claude names it after the real path.
fn project_folder(config_dir: &Path, cwd: &Path) -> PathBuf {
    let real = dunce::canonicalize(cwd).unwrap_or_else(|_| cwd.to_owned());
    config_dir.join("projects").join(project_dir_name(&real.to_string_lossy()))
}

/// The transcript file of conversation `id`: under `cwd`'s own folder first, else the one written last in any folder.
fn transcript_file(config_dir: &Path, cwd: &str, id: &str) -> Option<PathBuf> {
    let file = format!("{id}.jsonl");
    let projects = config_dir.join("projects");
    let direct = projects.join(project_dir_name(cwd)).join(&file);
    if direct.is_file() {
        return Some(direct);
    }
    // A folder claude saw through a symlink (/tmp on macOS) sits under its real path's name.
    let real = project_folder(config_dir, Path::new(cwd)).join(&file);
    if real.is_file() {
        return Some(real);
    }
    super::store::written_last(std::fs::read_dir(&projects).ok()?.flatten().map(|entry| entry.path().join(&file)).filter(|path| path.is_file()))
}

/// Whether claude filed conversation `id` under `cwd` itself, by the folder's name as given or as its real path. claude
/// resumes a conversation only in the folder it ran in: one of another checkout found by id would start, show its last
/// message and exit (#16).
fn own_transcript(config_dir: &Path, cwd: &str, id: &str) -> bool {
    let file = format!("{id}.jsonl");
    let real = dunce::canonicalize(cwd).map(|p| p.to_string_lossy().into_owned()).ok();
    [Some(cwd.to_owned()), real].into_iter().flatten().any(|folder| config_dir.join("projects").join(project_dir_name(&folder)).join(&file).is_file())
}

/// The newest conversation claude holds for `cwd` that changed at or after `since` and is not in `exclude`: the agent
/// of a session started without a conversation id. Older ones belong to whoever used the folder before the session,
/// which a session on a shared folder (`--path`) must not take over.
fn newest_conversation(config_dir: &Path, cwd: &str, since: std::time::SystemTime, exclude: &[String]) -> Option<String> {
    let dirs = [cwd.to_owned(), dunce::canonicalize(cwd).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()];
    dirs.iter()
        .filter(|d| !d.is_empty())
        .filter_map(|d| std::fs::read_dir(config_dir.join("projects").join(project_dir_name(d))).ok())
        .flatten()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|e| e == "jsonl"))
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path().file_stem()?.to_string_lossy().into_owned())))
        .filter(|(modified, _)| *modified >= since)
        .filter(|(_, id)| !exclude.contains(id))
        .max()
        .map(|(_, id)| id)
}

/// claude's conversations under one config folder.
pub(crate) struct Store(pub(crate) PathBuf);

impl TranscriptStore for Store {
    fn has(&self, cwd: Option<&str>, id: &str) -> bool {
        match cwd {
            Some(cwd) => own_transcript(&self.0, cwd, id),
            // A chat's folder is not passed, and claude files a conversation under its folder's name.
            None => any_project_has(&self.0, id),
        }
    }

    fn newest(&self, cwd: &str, since: std::time::SystemTime, exclude: &[String]) -> Option<String> {
        newest_conversation(&self.0, cwd, since, exclude)
    }

    fn file(&self, cwd: &str, id: &str) -> Option<PathBuf> {
        transcript_file(&self.0, cwd, id)
    }

    fn folder(&self, cwd: &Path) -> Option<PathBuf> {
        Some(project_folder(&self.0, cwd))
    }

    fn history(&self, cwd: &str, id: &str) -> HistoryMeta {
        let Some(text) = transcript_file(&self.0, cwd, id).and_then(|file| std::fs::read_to_string(file).ok()) else { return HistoryMeta::default() };
        let mode = transcript_mode_at(&text);
        HistoryMeta { mode_end: mode.as_ref().map(|(_, end)| *end), mode: mode.map(|(mode, _)| mode), model: transcript_model(&text), effort: None }
    }

    fn lists(&self) -> bool {
        true
    }

    fn candidates(&self, scope: &Scope) -> Vec<PathBuf> {
        let Ok(projects) = std::fs::read_dir(self.0.join("projects")) else { return Vec::new() };
        projects
            .flatten()
            .filter(|project| scope.matches_encoded(&project.file_name().to_string_lossy(), project_dir_name))
            .filter_map(|project| std::fs::read_dir(project.path()).ok())
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|e| e == "jsonl"))
            .collect()
    }

    fn summary(&self, path: &Path, text: &str, whole: bool) -> Option<Summary> {
        past_summary(path, text, whole)
    }
}

/// A conversation's row from its transcript: the title `/rename` gave it, else the person's first message; the
/// person's messages counted, leaving out claude's own (`isMeta`), a subagent's, tool results and typed commands.
fn past_summary(path: &Path, text: &str, whole: bool) -> Option<Summary> {
    let mut summary = Summary { id: path.file_stem()?.to_string_lossy().into_owned(), ..Summary::default() };
    let (mut first, mut named, mut turns) = (None, None, 0u32);
    for line in text.lines() {
        if !line.contains("\"type\"") {
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(line) else { continue };
        if let Some(branch) = record["gitBranch"].as_str().filter(|b| !b.is_empty()) {
            summary.branch = Some(branch.to_owned());
        }
        if summary.folder.is_none() {
            summary.folder = record["cwd"].as_str().map(str::to_owned);
        }
        match record["type"].as_str() {
            Some("custom-title") => named = record["customTitle"].as_str().map(str::to_owned).filter(|t| !t.trim().is_empty()),
            Some("user") if record["isMeta"] != true && record["isSidechain"] != true => {
                let Some(said) = person_text(&record["message"]["content"]) else { continue };
                turns += 1;
                first.get_or_insert(said);
            }
            _ => {}
        }
    }
    if turns == 0 && named.is_none() {
        return None;
    }
    summary.title = super::history::title_of(&named.or(first).unwrap_or_default());
    summary.turns = whole.then_some(turns);
    Some(summary)
}

/// What the person typed in a user record, or None for a record that is not their words: a tool result, a command
/// claude ran for them (`<command-name>`, `<local-command-stdout>`) or an interruption mark.
fn person_text(content: &Value) -> Option<String> {
    let text = match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => {
            if blocks.iter().any(|b| b["type"] == "tool_result") {
                return None;
            }
            blocks.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n")
        }
        _ => return None,
    };
    let trimmed = text.trim();
    let harness = trimmed.starts_with("<command-") || trimmed.starts_with("<local-command") || trimmed.starts_with("[Request interrupted");
    (!trimmed.is_empty() && !harness).then(|| trimmed.to_owned())
}

/// Whether any project folder holds conversation `id`. True when the folders cannot be listed.
fn any_project_has(config_dir: &Path, id: &str) -> bool {
    let Ok(projects) = std::fs::read_dir(config_dir.join("projects")) else { return true };
    let file = format!("{id}.jsonl");
    for project in projects {
        match project {
            Ok(project) if project.path().join(&file).is_file() => return true,
            Ok(_) => {}
            Err(_) => return true,
        }
    }
    false
}

/// The claude version whose transcript format the writer follows (`.hive/design-docs/2026-12-09-agent-switch.html`).
const WRITER_VERSION: &str = "2.1.341";

/// The model a carried assistant turn names. The turns came from another agent, and claude never sends an earlier
/// turn's model to the API; this value is one claude has written itself.
const CARRIED_MODEL: &str = "claude-haiku-5-5";

/// Writes `items` as a new claude conversation in `folder` (claude's project folder for the working folder `cwd`) and
/// answers its id. Every record chains to the one before by `parentUuid`: claude cuts the history short at a broken link.
pub(crate) fn write_transcript(folder: &Path, cwd: &str, items: &[Item]) -> Result<String, String> {
    let steps = super::write::steps(items);
    let id = sessions::new_uuid();
    let mut writer = RecordWriter { session: &id, cwd, at_ms: crate::now_ms() - steps.len() as i64 - 1, parent: None, message: None, records: Vec::new() };
    for step in &steps {
        writer.step(step);
    }
    super::write::write_atomically(folder, &format!("{id}.jsonl"), &writer.records)?;
    Ok(id)
}

struct RecordWriter<'a> {
    session: &'a str,
    cwd: &'a str,
    at_ms: i64,
    parent: Option<String>,
    /// The id of the assistant message the next block joins, until a user record or a result closes it.
    message: Option<String>,
    records: Vec<Value>,
}

impl RecordWriter<'_> {
    fn step(&mut self, step: &super::write::Step) {
        use super::write::Step;
        match step {
            Step::User(text) => {
                self.message = None;
                self.record("user", json!({ "role": "user", "content": text }));
            }
            Step::Assistant(text) => self.assistant(json!({ "type": "text", "text": text }), "end_turn"),
            Step::Call(call) => {
                let (name, input) = claude_call(call, self.cwd);
                self.assistant(json!({ "type": "tool_use", "id": call.id, "name": name, "input": input }), "tool_use");
            }
            Step::Result(outcome) => {
                self.message = None;
                let mut block = json!({ "type": "tool_result", "tool_use_id": outcome.id, "content": outcome.text });
                if outcome.error {
                    block["is_error"] = json!(true);
                }
                self.record("user", json!({ "role": "user", "content": [block] }));
            }
        }
    }

    fn assistant(&mut self, block: Value, stop_reason: &str) {
        let id = self.message.get_or_insert_with(|| format!("msg_{}", super::write::random_hex(12))).clone();
        let message = json!({
            "model": CARRIED_MODEL, "id": id, "type": "message", "role": "assistant", "content": [block],
            "stop_reason": stop_reason, "stop_sequence": null, "usage": { "input_tokens": 0, "output_tokens": 0 },
        });
        self.record("assistant", message);
    }

    fn record(&mut self, kind: &str, message: Value) {
        let uuid = sessions::new_uuid();
        self.at_ms += 1;
        self.records.push(json!({
            "parentUuid": self.parent, "isSidechain": false, "type": kind, "message": message, "uuid": uuid,
            "timestamp": super::write::iso(self.at_ms), "userType": "external", "entrypoint": "cli",
            "cwd": self.cwd, "sessionId": self.session, "version": WRITER_VERSION,
        }));
        self.parent = Some(uuid);
    }
}

/// The tool a call is in claude: its name and its input in claude's argument shape. A call that lacks the fields its
/// kind needs, and any kind claude has no tool for, keeps its own name and input.
fn claude_call(call: &super::write::Call, cwd: &str) -> (String, serde_json::Map<String, Value>) {
    use super::write::{absolute, edits, object, pick, text_field};
    let input = object(&call.input);
    let file = text_field(&input, &["file_path", "path"]).map(|path| absolute(path, cwd));
    let mapped = match (call.kind, file) {
        (Some(ToolKind::Read), Some(file)) => {
            let mut mapped = serde_json::Map::from_iter([("file_path".to_owned(), json!(file))]);
            mapped.extend(pick(&input, &["offset", "limit"]));
            Some(("Read", mapped))
        }
        (Some(ToolKind::Write), Some(file)) => {
            text_field(&input, &["content"]).map(|content| ("Write", serde_json::Map::from_iter([("file_path".to_owned(), json!(file)), ("content".to_owned(), json!(content))])))
        }
        (Some(ToolKind::Edit), Some(file)) => match edits(&input).as_slice() {
            [(old, new)] => {
                let mut mapped = serde_json::Map::from_iter([("file_path".to_owned(), json!(file)), ("old_string".to_owned(), json!(old)), ("new_string".to_owned(), json!(new))]);
                mapped.extend(pick(&input, &["replace_all"]));
                Some(("Edit", mapped))
            }
            [] => None,
            many => {
                let list: Vec<Value> = many.iter().map(|(old, new)| json!({ "old_string": old, "new_string": new })).collect();
                Some(("MultiEdit", serde_json::Map::from_iter([("file_path".to_owned(), json!(file)), ("edits".to_owned(), Value::Array(list))])))
            }
        },
        (Some(ToolKind::Shell), _) => text_field(&input, &["command"]).map(|command| ("Bash", serde_json::Map::from_iter([("command".to_owned(), json!(command))]))),
        (Some(ToolKind::Grep), _) => Some(("Grep", input.clone())),
        // pi's `ls` is a search too, but has no pattern.
        (Some(ToolKind::Glob), _) => text_field(&input, &["pattern"]).map(|_| ("Glob", input.clone())),
        _ => None,
    };
    match mapped {
        Some((name, input)) => (name.to_owned(), input),
        None => (call.name.clone(), input),
    }
}

#[cfg(test)]
pub(super) fn load(text: &str) -> Transcript {
    let mut transcript = Transcript::default();
    let mut fold = Fold::default();
    for record in super::store::json_lines(text).0 {
        fold.apply(&mut transcript, &record);
    }
    lose_unended(&fold, &mut transcript);
    transcript.items.iter_mut().for_each(adapter::settle);
    transcript
}

/// A transcript is read again when no process of ours runs its conversation (a daemon restart, a resume), so a background
/// subagent it started and never ended died with the process that ran it, or runs where nothing will tell us. It is
/// lost, not done (t-tjw6gzk0).
fn lose_unended(fold: &Fold, transcript: &mut Transcript) {
    for id in fold.unended_background() {
        if let Some(tool) = transcript.get_mut(id).and_then(|i| i.tool.as_mut()).filter(|t| t.status == ToolStatus::Running) {
            tool.status = ToolStatus::Lost;
        }
    }
    for id in &fold.shells {
        if let Some(task) = transcript.get_mut(id).and_then(|i| i.tool.as_mut()).and_then(|t| t.background.as_mut()).filter(|b| b.running()) {
            task.status = BackgroundStatus::Lost;
        }
    }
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
    /// What the agent said about its models since the runtime last took it.
    pub(crate) news: ModelNews,
    /// Between a turn's `init` and its `result`. A Stop hook's feedback inside a turn comes again as a `user` record;
    /// an `asyncRewake` hook's comes after the result and only as its hook event.
    turn_open: bool,
    /// Stop hooks claude started and has not answered for. An `asyncRewake` one runs as a child of the claude process
    /// after the turn ends, so the conversation reads idle while it waits: claude 2.1.339 sends its `hook_started`
    /// before the turn's `result` and its `hook_response` when the hook exits.
    stop_hooks_running: usize,
    /// What the person typed for each slash command record, by its uuid, until the skill body that answers it comes.
    commands: std::collections::HashMap<String, String>,
    /// Subagent calls claude runs in the background, by tool use id, until their `task_notification`.
    background: std::collections::HashSet<String>,
    /// Calls whose shell or monitor runs on in the background, by tool use id, until it ends. Unlike a background
    /// subagent the call itself is done once claude answers it, so its turn's group stops spinning.
    shells: std::collections::HashSet<String>,
    /// The call of each background shell, by claude's task id: a `task_updated` names only the task.
    shell_calls: std::collections::HashMap<String, String>,
    /// The model of the main thread's last model call, whose entry in a `result`'s `modelUsage` has its context window.
    main_model: Option<String>,
    /// The conversation the last `init` named.
    running: Option<String>,
    /// claude took an interrupt from Ktrlr, and no turn has ended since.
    interrupted: bool,
    /// The person's messages that wait in claude, by their item ids. An older claude does not say.
    waiting: Vec<String>,
    /// A replay is under way, and only its end tells whether a turn runs that a message would join.
    catching_up: bool,
    /// Messages sent during the replay.
    held: Vec<(String, Attachments)>,
    /// The model of each `set_model` claude has not answered, by request id: claude's refusal does not name the model.
    picks: Vec<(String, String)>,
    /// The model claude took last; none for its own default.
    model: Option<String>,
}

impl Fold {
    /// Applies one record. Answers the ids of the items it changed and what the runtime has to do.
    pub(crate) fn apply(&mut self, items: &mut Transcript, record: &Value) -> (Vec<String>, Signal) {
        if record["type"] == "system" && record["hook_event"] == "Stop" {
            match record["subtype"].as_str() {
                Some("hook_started") => self.stop_hooks_running += 1,
                Some("hook_response") => self.stop_hooks_running = self.stop_hooks_running.saturating_sub(1),
                _ => {}
            }
        }
        self.report_mode(record);
        let (mut changed, signal) = self.apply_record(items, record);
        changed.extend(self.background_task(items, record).filter(|id| !changed.contains(id)));
        self.keep_background_running(items, &changed);
        if let Some(parent) = record["parent_tool_use_id"].as_str() {
            for id in &changed {
                if let Some(item) = items.get_mut(id).filter(|i| i.id != parent) {
                    item.parent = Some(parent.to_owned());
                }
            }
        }
        (changed, signal)
    }

    /// A background subagent's call answers at once ("Async agent launched"), and its subagent goes on past the turn
    /// that started it (t-hzkephj5). claude 2.1.341 says so twice over. The stream has `system` records: `task_started`
    /// with `is_backgrounded` (before the call's result), `task_progress`, then `task_notification` with how it ended.
    /// The transcript file has the launch result's `toolUseResult.isAsync` and, at the end, a `user` message of origin
    /// `task-notification` with the same facts as tags. Without them the call read as done the moment it launched.
    /// Progress and notifications of a subagent in the foreground carry its tokens too.
    fn background_task(&mut self, items: &mut Transcript, record: &Value) -> Option<String> {
        if let Some(changed) = self.background_shell(items, record) {
            return changed;
        }
        match record["type"].as_str()? {
            "system" => {
                let id = record["tool_use_id"].as_str()?;
                let tokens = record["usage"]["total_tokens"].as_u64();
                match record["subtype"].as_str()? {
                    "task_started" if record["is_backgrounded"] == true => {
                        self.background.insert(id.to_owned());
                        items.get(id).is_some().then(|| id.to_owned())
                    }
                    "task_progress" => self.count_tokens(items, id, tokens),
                    "task_notification" => {
                        let ended = self.end_background(items, id, record["status"].as_str().unwrap_or_default(), record["summary"].as_str());
                        self.count_tokens(items, id, tokens).or(ended)
                    }
                    _ => None,
                }
            }
            "user" if record["toolUseResult"]["isAsync"] == true => {
                let id = record["message"]["content"].as_array()?.iter().find_map(|b| b["tool_use_id"].as_str())?;
                self.background.insert(id.to_owned());
                Some(id.to_owned())
            }
            "user" if record["origin"]["kind"] == "task-notification" => {
                let text = record["message"]["content"]
                    .as_str()
                    .map(str::to_owned)
                    .or_else(|| record["message"]["content"].as_array().map(|blocks| blocks.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n")))?;
                let id = tag(&text, "tool-use-id")?;
                let tokens = tag(&text, "subagent_tokens").and_then(|t| t.trim().parse().ok());
                let summary = tag(&text, "result").or_else(|| tag(&text, "summary"));
                let ended = self.end_background(items, &id, &tag(&text, "status").unwrap_or_default(), summary.as_deref());
                self.count_tokens(items, &id, tokens).or(ended)
            }
            _ => None,
        }
    }

    /// A shell or monitor claude runs in the background (t-ab9sb0l6), as claude 2.1.346 reports it. The stream has
    /// `task_started` with `is_backgrounded` and a `task_type` (`local_bash`), the launch result's
    /// `tool_use_result.backgroundTaskId` and `backgroundOutputPath`, `task_updated` with the end's status, and
    /// `task_notification` with `status`, `output_file`, `duration_ms` and a summary that names the exit code. The
    /// transcript file has the launch result as `toolUseResult` and the end as a `task-notification` message.
    /// Answers None when the record is not about a background shell, else the call it changed, if any.
    fn background_shell(&mut self, items: &mut Transcript, record: &Value) -> Option<Option<String>> {
        match (record["type"].as_str()?, record["subtype"].as_str()) {
            ("system", Some("task_started")) if record["is_backgrounded"] == true => {
                let id = record["tool_use_id"].as_str()?;
                let task = record["task_id"].as_str()?;
                is_shell(items, id, record["task_type"].as_str()).then(|| self.start_shell(items, id, task, None))
            }
            ("system", Some("task_updated")) => {
                let task = record["task_id"].as_str()?;
                if record["patch"]["is_backgrounded"] == true
                    && let Some(id) = record["tool_use_id"].as_str().or_else(|| self.shell_calls.get(task).map(String::as_str)).map(str::to_owned)
                    && is_shell(items, &id, record["task_type"].as_str())
                {
                    return Some(self.start_shell(items, &id, task, None));
                }
                let id = self.shell_calls.get(task)?.clone();
                let status = record["patch"]["status"].as_str().filter(|s| !matches!(*s, "running" | "pending"))?;
                Some(self.end_shell(items, &id, ShellEnd { status, ..ShellEnd::default() }))
            }
            ("system", Some("task_notification")) => {
                let id = record["tool_use_id"].as_str()?;
                has_shell(items, id).then(|| {
                    let end = ShellEnd {
                        status: record["status"].as_str().unwrap_or_default(),
                        summary: record["summary"].as_str().map(str::to_owned),
                        output_file: record["output_file"].as_str().map(str::to_owned),
                        duration_ms: record["duration_ms"].as_u64(),
                    };
                    self.end_shell(items, id, end)
                })
            }
            ("user", _) if record["origin"]["kind"] == "task-notification" => {
                let text = message_text(record)?;
                let id = tag(&text, "tool-use-id")?;
                has_shell(items, &id).then(|| {
                    let status = tag(&text, "status").unwrap_or_default();
                    let end = ShellEnd { status: &status, summary: tag(&text, "summary"), output_file: tag(&text, "output-file"), duration_ms: None };
                    self.end_shell(items, &id, end)
                })
            }
            ("user", _) => {
                let result = if record["tool_use_result"].is_object() { &record["tool_use_result"] } else { &record["toolUseResult"] };
                let task = result["backgroundTaskId"].as_str()?;
                let id = record["message"]["content"].as_array()?.iter().find_map(|b| b["tool_use_id"].as_str())?.to_owned();
                Some(self.start_shell(items, &id, task, result["backgroundOutputPath"].as_str()))
            }
            _ => None,
        }
    }

    /// Marks call `id` as the start of background task `task`, running until claude says it ended.
    fn start_shell(&mut self, items: &mut Transcript, id: &str, task: &str, output_file: Option<&str>) -> Option<String> {
        let item = items.get_mut(id)?;
        let started_at = item.started_at;
        let tool = item.tool.as_mut()?;
        let ended = tool.background.as_ref().is_some_and(|b| !b.running());
        let background = tool.background.get_or_insert_with(|| BackgroundTask { id: task.to_owned(), started_at, ..BackgroundTask::default() });
        if let Some(file) = output_file {
            background.output_file = Some(file.to_owned());
        }
        if !ended {
            self.shells.insert(id.to_owned());
        }
        self.shell_calls.insert(task.to_owned(), id.to_owned());
        self.background.remove(id);
        Some(id.to_owned())
    }

    /// Ends the background shell of call `id`. A later report of the same end (`task_updated`, then
    /// `task_notification`) only fills in what the first one lacked.
    fn end_shell(&mut self, items: &mut Transcript, id: &str, end: ShellEnd) -> Option<String> {
        let ending = self.shells.remove(id);
        let task = items.get_mut(id)?.tool.as_mut()?.background.as_mut()?;
        if ending {
            task.status = match end.status {
                "completed" => BackgroundStatus::Completed,
                "killed" | "stopped" => BackgroundStatus::Stopped,
                _ => BackgroundStatus::Failed,
            };
        }
        if let Some(summary) = end.summary.filter(|s| !s.trim().is_empty()) {
            task.exit_code = task.exit_code.or_else(|| exit_code(&summary)).or((task.status == BackgroundStatus::Completed).then_some(0));
            task.summary = Some(summary.trim().to_owned());
        }
        task.output_file = end.output_file.or(task.output_file.take());
        task.duration_ms = end.duration_ms.or(task.duration_ms);
        Some(id.to_owned())
    }

    /// Ends a background call that still runs. claude may notify again for one it resumed; that one is no longer ours.
    fn end_background(&mut self, items: &mut Transcript, id: &str, status: &str, summary: Option<&str>) -> Option<String> {
        if !self.background.remove(id) {
            return None;
        }
        let item = items.get_mut(id)?;
        let tool = item.tool.as_mut()?;
        tool.status = if status == "completed" { ToolStatus::Done } else { ToolStatus::Failed };
        if let Some(summary) = summary.filter(|s| !s.trim().is_empty()) {
            tool.output = clip(summary.trim(), MAX_OUTPUT);
        }
        item.ended_at = None;
        Some(id.to_owned())
    }

    /// The context a main-thread model call sent: its prompt, cached or not. A subagent's calls fill its own context,
    /// and claude's `<synthetic>` records made no call.
    fn count_context(&mut self, record: &Value) {
        let message = &record["message"];
        let Some(model) = message["model"].as_str().filter(|m| !m.starts_with('<')) else { return };
        if !record["parent_tool_use_id"].is_null() || record["isSidechain"] == true {
            return;
        }
        let usage = &message["usage"];
        let used: u64 = ["input_tokens", "cache_creation_input_tokens", "cache_read_input_tokens"].iter().filter_map(|k| usage[*k].as_u64()).sum();
        if used > 0 {
            self.news.context_used = Some(used);
            self.main_model = Some(model.to_owned());
        }
    }

    /// The context window of the main thread's model, from a `result`'s `modelUsage` (keyed by model id, with each
    /// subagent's model beside it).
    fn context_window(&self, usage: &Value) -> Option<u64> {
        let usage = usage.as_object()?;
        let window = |entry: &Value| entry["contextWindow"].as_u64().filter(|w| *w > 0);
        if let Some(model) = &self.main_model
            && let Some(entry) = usage.iter().find(|(id, _)| *id == model || model.starts_with(id.as_str())).map(|(_, e)| e)
        {
            return window(entry);
        }
        match usage.values().collect::<Vec<_>>().as_slice() {
            [only] => window(only),
            _ => None,
        }
    }

    fn count_tokens(&self, items: &mut Transcript, id: &str, tokens: Option<u64>) -> Option<String> {
        let tokens = tokens?;
        let tool = items.get_mut(id)?.tool.as_mut()?;
        (tool.tokens != Some(tokens)).then(|| {
            tool.tokens = Some(tokens);
            id.to_owned()
        })
    }

    /// Background calls the records read so far started and never ended.
    pub(crate) fn unended_background(&self) -> impl Iterator<Item = &String> {
        self.background.iter()
    }

    fn keep_background_running(&self, items: &mut Transcript, changed: &[String]) {
        for id in changed.iter().filter(|id| self.background.contains(*id)) {
            let Some(item) = items.get_mut(id) else { continue };
            if let Some(tool) = item.tool.as_mut().filter(|t| t.status == ToolStatus::Done) {
                tool.status = ToolStatus::Running;
                item.ended_at = None;
            }
        }
    }

    /// claude names its mode at start and after each change, and refuses a `set_permission_mode` or `set_model` with an
    /// error reply.
    fn report_mode(&mut self, record: &Value) {
        if record["type"] == "system" {
            self.news.mode = record["permissionMode"].as_str().map(str::to_owned);
        }
        if record["type"] != "control_response" {
            return;
        }
        let request = record["response"]["request_id"].as_str().unwrap_or_default();
        let picked = self.picks.iter().position(|(id, _)| id == request).map(|at| self.picks.remove(at).1);
        if record["response"]["subtype"] == "error" {
            let error = |fallback: &str| record["response"]["error"].as_str().unwrap_or(fallback).to_owned();
            if request.starts_with(MODE_REQUEST) {
                self.news.refused = Some((Refused::Mode, error("claude refused the mode")));
            } else if request.starts_with(MODEL_REQUEST) {
                self.news.refused = Some((Refused::Model, error("claude refused the model")));
                // After a restart the session's own pick can be the one claude refuses.
                self.news.refused_pick = picked.map(|value| RefusedPick { works: self.model.clone().filter(|model| *model != value), value });
            }
        } else if picked.is_some() {
            self.model = picked;
        }
    }

    fn apply_record(&mut self, items: &mut Transcript, record: &Value) -> (Vec<String>, Signal) {
        match record["type"].as_str().unwrap_or_default() {
            "system" if record["subtype"] == "init" => {
                self.news.model = record["model"].as_str().map(str::to_owned);
                // Each turn's init names the conversation claude writes. After /clear it is a new one, and only the
                // init says which: the reset record of claude 2.1.345 and 2.1.357 names an id it never writes a transcript
                // for. The first init is the one the process started on, which the place already holds.
                if let Some(id) = record["session_id"].as_str().filter(|id| !id.is_empty())
                    && let Some(was) = self.running.replace(id.to_owned())
                    && was != id
                {
                    self.news.conversation = Some(id.to_owned());
                }
                self.turn_open = true;
                (Vec::new(), Signal::TurnBegan)
            }
            "system" if record["subtype"] == "hook_response" && record["hook_event"] == "Stop" && record["exit_code"] == 2 && !self.turn_open => {
                let Some(id) = record["uuid"].as_str() else { return (Vec::new(), Signal::None) };
                let feedback = record["stderr"].as_str().filter(|t| !t.trim().is_empty()).or(record["output"].as_str()).unwrap_or_default();
                (said(items, id, None, &format!("Stop hook feedback:\n{feedback}"), Vec::new()), Signal::None)
            }
            "control_response" if record["response"]["request_id"].as_str().is_some_and(|r| r.starts_with(INITIALIZE_REQUEST)) && record["response"]["subtype"] == "success" => {
                self.news.models = Some(models_of(&record["response"]["response"]));
                self.news.commands = Some(commands_of(&record["response"]["response"]));
                (Vec::new(), Signal::None)
            }
            "command_lifecycle" => {
                if let Some(message) = record["command_uuid"].as_str().map(message_id) {
                    self.waiting.retain(|waiting| *waiting != message);
                    if record["state"] == "queued" {
                        self.waiting.push(message);
                    }
                }
                (Vec::new(), Signal::None)
            }
            "control_response" if record["response"]["request_id"].as_str().is_some_and(|r| r.starts_with(INTERRUPT_REQUEST)) && record["response"]["subtype"] == "success" => {
                self.interrupted = true;
                let messages = record["response"]["response"]["cancelled"].as_array().into_iter().flatten().filter_map(Value::as_str).map(message_id).collect();
                self.news.dropped = Some(Dropped { messages, in_turn: self.turn_open });
                (Vec::new(), Signal::None)
            }
            // The whole list again, soon after a command, a skill or a plugin came or went.
            "system" if record["subtype"] == "commands_changed" => {
                self.news.commands = Some(commands_of(record));
                (Vec::new(), Signal::None)
            }
            // `/clear`: claude drops what the model saw. The id it goes on under comes with the next `init`: claude 2.1.357
            // sends one at once, 2.1.345 only when the next turn begins.
            "conversation_reset" => {
                let id = record["uuid"].as_str().or(record["new_conversation_id"].as_str()).unwrap_or("cleared").to_owned();
                self.news.context_cleared = true;
                // claude names what cleared the conversation: `clear` for the command under all its names, others for its own reasons,
                // such as `plan_mode_exit`. An older claude names nothing.
                let by_command = record["trigger"].as_str().is_none_or(|trigger| trigger == "clear");
                self.news.conversation_left = Some(if by_command { Left::ByCommand } else { Left::ByItself });
                self.news.left_on = record["user_message_uuid"].as_str().map(message_id);
                // A process whose first message is `/clear` never sent an init for the conversation it left.
                if self.running.is_none() {
                    self.running = record["session_id"].as_str().map(str::to_owned);
                }
                (cleared(items, &id), Signal::None)
            }
            "stream_event" => (self.stream(items, &record["event"]), Signal::None),
            "assistant" => {
                self.count_context(record);
                (self.assistant(items, record), Signal::None)
            }
            "user" => (self.skill(items, record).unwrap_or_else(|| user(items, record)), Signal::None),
            "attachment" => (queued(items, record), Signal::None),
            "result" => {
                self.turn_open = false;
                self.news.answered = answered(record);
                self.news.context_window = self.context_window(&record["modelUsage"]);
                let stopped = std::mem::take(&mut self.interrupted) && ends_on_interrupt(record);
                let error = (!stopped && (record["is_error"] == true || record["subtype"] != "success"))
                    .then(|| record["result"].as_str().or(record["subtype"].as_str()).unwrap_or("the turn failed").to_owned());
                (Vec::new(), Signal::TurnDone { error })
            }
            "control_request" if record["request"]["subtype"] == "can_use_tool" => {
                let request = &record["request"];
                let Some(request_id) = record["request_id"].as_str() else { return (Vec::new(), Signal::None) };
                let tool_id = request["tool_use_id"].as_str().map(str::to_owned).unwrap_or_else(|| format!("ask-{request_id}"));
                let item = items.entry(&tool_id, || Item {
                    tool: Some(ToolCall { name: request["tool_name"].as_str().unwrap_or_default().to_owned(), input: request["input"].clone(), ..ToolCall::default() }),
                    ..item(tool_id.clone(), ItemKind::Tool)
                });
                if let Some(tool) = item.tool.as_mut() {
                    tool.status = ToolStatus::Asking;
                    tool.request = Some(request_id.to_owned());
                    tool.host_only = tool.name == PLAN_EXIT_TOOL;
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
                items.entry(id, || Item { tool: Some(tool), streaming: true, ..item(id.to_owned(), ItemKind::Tool) });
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
                let Some(tool) = items.entry(&id, || Item { tool: Some(ToolCall::default()), streaming: true, ..item(id.clone(), ItemKind::Tool) }).tool.as_mut() else { return Vec::new() };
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
                    let item = items.entry(&id, || Item { tool: Some(ToolCall::default()), streaming: true, ..item(id.clone(), ItemKind::Tool) });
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
        let item = items.entry(&id, || Item { streaming: true, ..item(id.clone(), kind) });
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
                    let item = items.entry(&block_id, || item(block_id.clone(), ItemKind::Assistant));
                    item.text = text;
                    item.streaming = false;
                    changed.push(block_id);
                }
                "thinking" => {
                    let text = block["thinking"].as_str().unwrap_or_default();
                    if text.trim().is_empty() && items.get(&block_id).is_none() {
                        continue;
                    }
                    let item = items.entry(&block_id, || item(block_id.clone(), ItemKind::Thinking));
                    if !text.trim().is_empty() {
                        item.text = text.to_owned();
                    }
                    item.streaming = false;
                    changed.push(block_id);
                }
                "tool_use" => {
                    let Some(id) = block["id"].as_str() else { continue };
                    let item = items.entry(id, || Item { tool: Some(ToolCall::default()), ..item(id.to_owned(), ItemKind::Tool) });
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

impl Fold {
    /// A loaded skill's Markdown goes into the row that loaded it: the `Skill` call, or the person's slash command.
    /// claude marks it `isMeta` in its file and `isSynthetic` in the stream. `None` leaves the record to [`user`].
    fn skill(&mut self, items: &mut Transcript, record: &Value) -> Option<Vec<String>> {
        let text = result_text(&record["message"]["content"]);
        if record["isMeta"] != true {
            if let Some(typed) = skills::claude_command(&text)
                && let Some(id) = record["uuid"].as_str()
            {
                self.commands.insert(id.to_owned(), typed);
            }
        }
        if record["isMeta"] != true && record["isSynthetic"] != true {
            return None;
        }
        let body = skills::claude_body(&text)?;
        if let Some(call) = record["sourceToolUseID"].as_str()
            && let Some(tool) = items.get_mut(call).and_then(|i| i.tool.as_mut())
        {
            tool.output = clip(body, skills::MAX_BODY);
            return Some(vec![call.to_owned()]);
        }
        if let Some(command) = record["parentUuid"].as_str()
            && let Some(typed) = self.commands.remove(command)
        {
            items.entry(command, || skills::item(command, &typed, body));
            return Some(vec![command.to_owned()]);
        }
        // The stream names neither, but the body follows its call's result at once.
        if let Some(call) = items.items.iter_mut().rev().find(|i| i.tool.as_ref().is_some_and(|t| t.name == "Skill" && t.output.starts_with("Launching skill"))) {
            if let Some(tool) = call.tool.as_mut() {
                tool.output = clip(body, skills::MAX_BODY);
            }
            return Some(vec![call.id.clone()]);
        }
        let id = record["uuid"].as_str()?;
        items.entry(id, || skills::item(id, &format!("/{}", skills::claude_body_name(body)), body));
        Some(vec![id.to_owned()])
    }
}

fn user(items: &mut Transcript, record: &Value) -> Vec<String> {
    let content = &record["message"]["content"];
    // Harness text, not the person's: claude marks it `isMeta` in its file and `isSynthetic` in the stream, as with the
    // note it adds after reading an image it shrank ("[Image: original 3200x600, displayed at 2576x483. ...]").
    if record["isMeta"] == true || record["isSynthetic"] == true {
        return meta(items, record, content);
    }
    let mut changed = Vec::new();
    let mut texts = Vec::new();
    let mut images = Vec::new();
    let labels: Vec<String> = record["imagePasteIds"].as_array().into_iter().flatten().filter_map(Value::as_u64).map(|n| format!("Image #{n}")).collect();
    match content {
        Value::String(text) => texts.push(text.clone()),
        _ => {
            for block in content.as_array().into_iter().flatten() {
                match block["type"].as_str().unwrap_or_default() {
                    "tool_result" => {
                        let Some(id) = block["tool_use_id"].as_str() else { continue };
                        let shown: Vec<ImageRef> = block["content"].as_array().into_iter().flatten().filter_map(|b| items.images.block(b, "Image".to_owned())).collect();
                        let item = items.entry(id, || Item { tool: Some(ToolCall::default()), ..item(id.to_owned(), ItemKind::Tool) });
                        for image in shown {
                            if !item.images.iter().any(|i| i.id == image.id) {
                                item.images.push(image);
                            }
                        }
                        let tool = item.tool.get_or_insert_with(ToolCall::default);
                        tool.output = clip(&result_text(&block["content"]), MAX_OUTPUT);
                        tool.request = None;
                        tool.status = match (block["is_error"] == true, tool.status) {
                            (_, ToolStatus::Denied) => ToolStatus::Denied,
                            (true, _) => ToolStatus::Failed,
                            (false, _) => ToolStatus::Done,
                        };
                        changed.push(id.to_owned());
                    }
                    "text" => texts.push(block["text"].as_str().unwrap_or_default().to_owned()),
                    "image" => {
                        let label = labels.get(images.len()).cloned().unwrap_or_else(|| "Image".to_owned());
                        images.extend(items.images.block(block, label));
                    }
                    _ => {}
                }
            }
        }
    }
    // A subagent's prompt reaches the stream as a user record of the Agent call; the person never wrote it (t-dq3zdml1).
    let in_subagent = !record["parent_tool_use_id"].is_null() || record["isSidechain"] == true;
    if let Some(id) = record["uuid"].as_str().filter(|_| !in_subagent && (!texts.is_empty() || !images.is_empty())) {
        changed.extend(said(items, id, record["origin"]["kind"].as_str(), &texts.join("\n"), images));
    }
    changed
}

/// A message claude delivered in the middle of a turn: the person's, a background task's end or another session's.
fn queued(items: &mut Transcript, record: &Value) -> Vec<String> {
    let attachment = &record["attachment"];
    if attachment["type"] != "queued_command" || attachment["isMeta"] == true {
        return Vec::new();
    }
    let Some(id) = record["uuid"].as_str() else { return Vec::new() };
    let origin = attachment["origin"]["kind"].as_str().or((attachment["commandMode"] == "task-notification").then_some("task-notification"));
    let labels: Vec<String> = attachment["imagePasteIds"].as_array().into_iter().flatten().filter_map(Value::as_u64).map(|n| format!("Image #{n}")).collect();
    let (text, images) = match &attachment["prompt"] {
        Value::String(text) => (text.clone(), Vec::new()),
        Value::Array(blocks) => {
            let text = blocks.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n");
            let images = blocks.iter().filter(|b| b["type"] == "image").enumerate().filter_map(|(n, b)| items.images.block(b, labels.get(n).cloned().unwrap_or_else(|| "Image".to_owned()))).collect();
            (text, images)
        }
        _ => return Vec::new(),
    };
    said(items, id, origin, &text, images)
}

/// claude's own records about the person's message: where a pasted image came from, and a Stop hook's feedback.
fn meta(items: &mut Transcript, record: &Value, content: &Value) -> Vec<String> {
    let text = match content {
        Value::String(text) => text.clone(),
        _ => content.as_array().into_iter().flatten().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
    };
    if text.trim_start().starts_with("Stop hook feedback") {
        let Some(id) = record["uuid"].as_str() else { return Vec::new() };
        return said(items, id, None, &text, Vec::new());
    }
    let sources: Vec<&str> = text.lines().filter_map(|l| l.trim().strip_prefix("[Image: source: ")?.strip_suffix(']')).collect();
    let Some(parent) = record["parentUuid"].as_str().filter(|_| !sources.is_empty()) else { return Vec::new() };
    let Some(item) = items.get_mut(parent) else { return Vec::new() };
    let mut named = false;
    for (image, path) in item.images.iter_mut().filter(|i| i.path.is_none()).zip(sources) {
        image.path = Some(path.to_owned());
        image.name = std::path::Path::new(path).file_name().map_or_else(|| path.to_owned(), |n| n.to_string_lossy().into_owned());
        named = true;
    }
    if named { vec![parent.to_owned()] } else { Vec::new() }
}

/// A user record's words: the person's message, or a harness event when claude wrote it (`origin`, or the text's
/// own markers when the record has no origin).
fn said(items: &mut Transcript, id: &str, origin: Option<&str>, text: &str, mut images: Vec<ImageRef>) -> Vec<String> {
    if let Some((runs, words)) = super::shell::read_back(text) {
        let mut changed = Vec::new();
        for (n, (command, stdout, stderr)) in runs.iter().enumerate() {
            let row = format!("{id}-shell-{n}");
            items.entry(&row, || super::shell::history_row(&row, command, stdout, stderr));
            changed.push(row);
        }
        if !words.is_empty() || !images.is_empty() {
            changed.extend(said(items, id, origin, words, images));
        }
        return changed;
    }
    if let Some(event) = harness_event(origin, text) {
        items.entry(id, || Item { text: text.to_owned(), event: Some(event), images, ..item(id.to_owned(), ItemKind::Event) });
        return vec![id.to_owned()];
    }
    let words = without_reminders(text);
    let trimmed = words.trim_start();
    if trimmed.starts_with("[Request interrupted") {
        items.entry(id, || Item {
            text: trimmed.to_owned(),
            event: Some(HarnessEvent { kind: EventKind::Interrupted, summary: "Interrupted".into(), failed: false }),
            ..item(id.to_owned(), ItemKind::Event)
        });
        return vec![id.to_owned()];
    }
    if images.is_empty() && trimmed.contains("<command-name>") {
        return command_record(items, id, trimmed);
    }
    if images.is_empty() && trimmed.starts_with("<local-command-stdout>") {
        return command_output(items, trimmed);
    }
    if images.is_empty() && (trimmed.is_empty() || trimmed.starts_with("<command-") || trimmed.starts_with("<local-command") || trimmed.starts_with("Caveat:")) {
        return Vec::new();
    }
    let home = std::env::home_dir();
    if images.is_empty()
        && let Some(path) = super::images::image_path(trimmed, home.as_deref())
    {
        images.push(items.images.file(&path));
    }
    let words = words.trim().to_owned();
    items.entry(id, || Item { text: words, images, ..item(id.to_owned(), ItemKind::User) });
    vec![id.to_owned()]
}

/// The "Context cleared" row of a `/clear`.
fn cleared(items: &mut Transcript, id: &str) -> Vec<String> {
    items.entry(id, || Item { event: Some(HarnessEvent { kind: EventKind::Cleared, summary: "Context cleared".to_owned(), failed: false }), ..item(id.to_owned(), ItemKind::Event) });
    vec![id.to_owned()]
}

/// claude's record of a command the person typed, as its file keeps it (`<command-name>/clear</command-name>`). A
/// `/clear` record starts the file of the conversation it opened, so a history read back draws the cleared row there.
/// Any other command record stays hidden: a skill's row comes from its body (`Fold::skill`), and a built-in's from
/// the send that typed it.
fn command_record(items: &mut Transcript, id: &str, text: &str) -> Vec<String> {
    let typed = skills::claude_command(text).unwrap_or_default();
    if typed.split_whitespace().next() == Some("/clear") { cleared(items, id) } else { Vec::new() }
}

/// What a command printed (`<local-command-stdout>Compacted</local-command-stdout>`), into the newest command row.
fn command_output(items: &mut Transcript, text: &str) -> Vec<String> {
    let output = text.trim().trim_start_matches("<local-command-stdout>").trim_end_matches("</local-command-stdout>").trim();
    let Some(row) = items.items.iter_mut().rev().find(|i| i.event.as_ref().is_some_and(|e| e.kind == EventKind::Slash)) else { return Vec::new() };
    if output.is_empty() || row.text == output {
        return Vec::new();
    }
    row.text = output.to_owned();
    vec![row.id.clone()]
}

/// The person's text without the `<system-reminder>` blocks claude appends to it for the model.
fn without_reminders(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("<system-reminder>") {
        out.push_str(&rest[..start]);
        match rest[start..].find("</system-reminder>") {
            Some(end) => rest = &rest[start + end + "</system-reminder>".len()..],
            None => {
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// What a message claude wrote into the conversation is, or None for the person's own words.
fn harness_event(origin: Option<&str>, text: &str) -> Option<HarnessEvent> {
    let t = text.trim_start();
    let event = |kind, summary: String, failed| Some(HarnessEvent { kind, summary: one_line(&summary), failed });
    if origin == Some("task-notification") || t.starts_with("<task-notification>") {
        // claude files an asyncRewake Stop hook's wake as a task notification, its stderr in a reminder that calls it a
        // "blocking error". Exit 2 is how the hook wakes the agent, so the row is a quiet wake, not a failure.
        if tag(t, "summary").as_deref() == Some("Stop hook feedback") {
            let reminder = tag(t, "system-reminder").unwrap_or_default();
            let feedback = reminder.split_once("Stop hook blocking error from command").and_then(|(_, rest)| rest.split_once(": ")).map_or(reminder.as_str(), |(_, f)| f);
            return event(EventKind::Hook, wake_summary(feedback), false);
        }
        let status = tag(t, "status").unwrap_or_default();
        let failed = matches!(status.as_str(), "failed" | "killed" | "error" | "timeout");
        let summary = tag(t, "summary").unwrap_or_else(|| if status.is_empty() { "A background task ended".to_owned() } else { format!("A background task {status}") });
        return event(EventKind::Task, summary, failed);
    }
    if let Some(rest) = t.strip_prefix("Stop hook feedback") {
        return event(EventKind::Hook, wake_summary(rest.trim_start_matches(':')), false);
    }
    if t.starts_with("This session is being continued from a previous conversation") {
        return event(EventKind::Compacted, "Earlier turns were compacted into a summary".to_owned(), false);
    }
    if origin == Some("peer") || t.starts_with("<cross-session-message") {
        let from = attribute(t, "from-name").or_else(|| attribute(t, "from")).unwrap_or_else(|| "another session".to_owned());
        let body = t.split_once('>').map_or(t, |(_, b)| b).lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("</")).unwrap_or_default();
        return event(EventKind::Message, format!("Message from {from}: {body}"), false);
    }
    if let Some(command) = tag(t, "bash-input").filter(|_| t.starts_with("<bash-input>")) {
        return event(EventKind::Command, format!("! {command}"), false);
    }
    if t.starts_with("<bash-stdout>") || t.starts_with("<bash-stderr>") {
        let stderr = tag(t, "bash-stderr").unwrap_or_default();
        let output = tag(t, "bash-stdout").filter(|o| !o.trim().is_empty()).unwrap_or_else(|| stderr.clone());
        let first = output.lines().find(|l| !l.trim().is_empty()).unwrap_or("(no output)").to_owned();
        return event(EventKind::Command, format!("Output: {first}"), !stderr.trim().is_empty());
    }
    if t.starts_with("<system-reminder>") && without_reminders(t).trim().is_empty() {
        let inner = tag(t, "system-reminder").unwrap_or_default();
        let first = inner.lines().map(|l| l.trim().trim_start_matches('#').trim()).find(|l| !l.is_empty()).unwrap_or("Reminder").to_owned();
        return event(EventKind::Reminder, first, false);
    }
    None
}

/// The text between the first `<name>` and its `</name>`.
/// How claude said a background shell ended.
#[derive(Default)]
struct ShellEnd<'a> {
    status: &'a str,
    summary: Option<String>,
    output_file: Option<String>,
    duration_ms: Option<u64>,
}

/// Whether the background task of call `id` is a shell or monitor rather than a subagent: by claude's `task_type` when
/// the record has one, else by the call's tool.
fn is_shell(items: &Transcript, id: &str, task_type: Option<&str>) -> bool {
    match task_type {
        Some("local_agent" | "local_workflow" | "remote_agent" | "in_process_teammate") => false,
        Some(_) => true,
        None => items.get(id).and_then(|i| i.tool.as_ref()).is_some_and(|t| t.kind != Some(ToolKind::Agent)),
    }
}

fn has_shell(items: &Transcript, id: &str) -> bool {
    items.get(id).and_then(|i| i.tool.as_ref()).is_some_and(|t| t.background.is_some())
}

/// The exit code a summary names ("... failed with exit code 3").
fn exit_code(summary: &str) -> Option<i32> {
    let rest = &summary[summary.find("exit code ")? + "exit code ".len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '-').collect();
    digits.parse().ok()
}

/// The item id of the person's message that claude names by `uuid` (`name_message`).
fn message_id(uuid: &str) -> String {
    format!("{MESSAGE_ID}{uuid}")
}

/// Whether a `result` can be the end of a turn that was interrupted, which claude reports as an error without words. An older claude gives
/// no `terminal_reason`.
fn ends_on_interrupt(result: &Value) -> bool {
    let aborted = result["terminal_reason"].as_str().is_none_or(|reason| reason.starts_with("aborted_"));
    result["subtype"] == "error_during_execution" && result["result"].is_null() && aborted
}

/// The messages of the turn that a `result` ends: the one that began it and each one claude took into it. The single name counts too, for a
/// claude that sends no list.
fn answered(result: &Value) -> Vec<String> {
    let all = result["user_message_uuids"].as_array().into_iter().flatten();
    all.chain([&result["user_message_uuid"]]).filter_map(Value::as_str).map(message_id).collect()
}

/// A `user` record's text, from a plain string or its text blocks.
fn message_text(record: &Value) -> Option<String> {
    let content = &record["message"]["content"];
    content.as_str().map(str::to_owned).or_else(|| content.as_array().map(|blocks| blocks.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n")))
}

fn tag(text: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let start = text.find(&open)? + open.len();
    let end = text[start..].find(&format!("</{name}>"))?;
    Some(text[start..start + end].trim().to_owned())
}

/// The row of a Stop hook's feedback that woke the agent: "Woken: " and what the hook said changed. A hook that
/// gives a headline and then detail lines ("orc wait: something changed." then "ktrlr-pages: busy -> ready") is
/// summed up by the details, each `name: before -> after` as "name after"; a one-line feedback is its own summary.
fn wake_summary(feedback: &str) -> String {
    let lines: Vec<&str> = feedback
        .lines()
        .map(|l| {
            let l = l.trim();
            // claude names the hook command first in its own feedback record ("[hook.sh]: Reply with BANANA."), or
            // brackets the whole line ("[Run the formatter.]").
            match l.strip_prefix('[') {
                Some(rest) => rest.split_once("]: ").map_or_else(|| rest.strip_suffix(']').unwrap_or(l), |(_, said)| said).trim(),
                None => l,
            }
        })
        .filter(|l| !l.is_empty())
        .collect();
    let details = if lines.len() > 1 { &lines[1..] } else { &lines[..] };
    let said: Vec<String> = details
        .iter()
        .map(|line| match line.split_once(": ").and_then(|(name, change)| Some((name, change.rsplit_once(" -> ")?.1))) {
            Some((name, now)) if !name.contains(' ') => format!("{name} {}", now.trim()),
            _ => (*line).to_owned(),
        })
        .collect();
    if said.is_empty() { "Woken by a Stop hook".to_owned() } else { format!("Woken: {}", said.join(", ")) }
}

/// The value of `name="..."` in the first tag of `text`.
fn attribute(text: &str, name: &str) -> Option<String> {
    let head = &text[..text.find('>')?];
    let start = head.find(&format!(" {name}=\""))? + name.len() + 3;
    let end = head[start..].find('"')?;
    Some(head[start..start + end].to_owned())
}

/// The first line of `text`, at most 200 characters.
fn one_line(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    super::clip_words(line, 200)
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
        let Some(end) = rest
            .char_indices()
            .find(|&(_, c)| {
                let closes = c == '"' && !escaped;
                escaped = c == '\\' && !escaped;
                closes
            })
            .map(|(i, _)| i)
        else {
            continue;
        };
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

/// claude's side of `AgentAdapter`.
pub(crate) struct Adapter;

impl Adapter {
    /// The file of the slot's conversation, when it has one claude kept.
    fn transcript_of(&self, inner: &Arc<Inner>, slot: &Slot) -> Option<PathBuf> {
        let session = &slot.session;
        self.store(inner)?.file(&session.path, slot.conversation()?)
    }

    fn fold_history(&self, session: &str, file: &Path, text: &str) -> Transcript {
        let mut transcript = Transcript::default();
        let (records, dropped) = super::store::json_lines(text);
        super::store::log_dropped(session, self.name(), file, dropped);
        let mut fold = Fold::default();
        for record in &records {
            let (changed, _) = fold.apply(&mut transcript, record);
            if let Some(at) = super::record_time(record) {
                for id in changed {
                    transcript.recorded_at.entry(id).or_insert(at);
                }
            }
        }
        lose_unended(&fold, &mut transcript);
        transcript.items.iter_mut().for_each(adapter::settle);
        transcript
    }
}

impl AgentAdapter for Adapter {
    fn terminal_commands(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("login", "Sign in to your Anthropic account"),
            ("logout", "Sign out from your Anthropic account"),
            ("config", "Open the settings"),
            ("mcp", "Manage MCP servers"),
            ("permissions", "Manage allow and deny rules for tools"),
            ("hooks", "Manage hook configurations"),
            ("agents", "Manage subagents"),
            ("memory", "Edit memory files"),
            ("doctor", "Check the installation"),
            ("ide", "Manage IDE integrations"),
            ("terminal-setup", "Set up Shift+Enter for newlines"),
        ]
    }

    fn name(&self) -> &'static str {
        "claude"
    }

    /// `/reset` and `/new` are claude's other names for `/clear`. A person's own command of one of these names hides claude's: the list
    /// then has it as an entry of its own, while the entry of `/clear` still claims the name as an alias. A list with no built-in
    /// commands is not from a claude that says which are its own.
    fn leaves_conversation(&self, text: &str, commands: &[CommandChoice]) -> bool {
        let Some(name @ ("clear" | "reset" | "new")) = text.split_whitespace().next().and_then(|word| word.strip_prefix('/')) else { return false };
        let tells = commands.iter().any(|c| c.kind == "command");
        !(tells && commands.iter().any(|c| c.kind == "skill" && c.name == name))
    }

    /// An approved plan can clear the context (reset trigger `plan_mode_exit`). Its other triggers of that kind have no known cause, and the
    /// Agent SDK reference says only `/clear` resets a headless run, which a plain allow of the plan confirmed with 2.1.358. This guards a
    /// claude that changes that.
    fn leaves_by_itself_in(&self, mode: Option<&str>) -> bool {
        mode == Some("plan")
    }

    fn writes_history(&self) -> bool {
        true
    }

    fn write_history(&self, inner: &Arc<Inner>, items: &[Item], cwd: &Path, _source: Agent) -> Result<String, String> {
        let folder = self.store(inner).and_then(|store| store.folder(cwd)).ok_or("claude's config folder is not known on this machine")?;
        let real = dunce::canonicalize(cwd).unwrap_or_else(|_| cwd.to_owned());
        write_transcript(&folder, &real.to_string_lossy(), items)
    }

    fn read_history(&self, inner: &Arc<Inner>, slot: &Slot) -> Result<Transcript, String> {
        let session = &slot.session;
        if let Some(file) = self.transcript_of(inner, slot)
            && let Some(text) = super::store::read_transcript(&session.id, self.name(), &file)
        {
            return Ok(self.fold_history(&session.id, &file, &text));
        }
        Ok(Transcript::default())
    }

    fn dates_records(&self) -> bool {
        true
    }

    fn runs_hosted(&self) -> bool {
        true
    }

    fn reattach_fold(&self, _inner: &Arc<Inner>, _slot: &Slot, settings: &Settings) -> Result<Box<dyn FoldApi>, RpcError> {
        Ok(Box::new(Fold { catching_up: true, model: settings.model.map(str::to_owned), ..Fold::default() }))
    }

    fn read_history_prefix(&self, inner: &Arc<Inner>, slot: &Slot, len: u64) -> Result<Transcript, String> {
        let Some(file) = self.transcript_of(inner, slot) else { return Ok(Transcript::default()) };
        Ok(self.fold_history(&slot.session.id, &file, &super::store::read_prefix(&file, len)?))
    }

    fn tool_kind(&self, name: &str) -> Option<ToolKind> {
        Some(match name.to_ascii_lowercase().as_str() {
            "bash" => ToolKind::Shell,
            "read" => ToolKind::Read,
            "write" => ToolKind::Write,
            "edit" | "multiedit" => ToolKind::Edit,
            "grep" => ToolKind::Grep,
            "glob" => ToolKind::Glob,
            "webfetch" | "websearch" => ToolKind::Web,
            "todowrite" => ToolKind::Todo,
            "task" | "agent" => ToolKind::Agent,
            "skill" => ToolKind::Skill,
            _ => return None,
        })
    }

    fn todos(&self, name: &str, input: &Value) -> Vec<TodoStep> {
        if !name.eq_ignore_ascii_case("todowrite") {
            return Vec::new();
        }
        adapter::todo_steps(input)
    }

    fn store(&self, inner: &Inner) -> Option<Box<dyn TranscriptStore>> {
        let dir = inner.options.claude_config_dir.clone().or_else(config_dir_from_env)?;
        Some(Box::new(Store(dir)))
    }

    fn mode_info(&self) -> Vec<ModeInfo> {
        MODES.iter().map(|mode| describe_mode(MODE_ROWS, mode)).collect()
    }

    fn with_mode(&self, line: &str, mode: Option<&str>, structured: bool) -> String {
        with_mode(line, mode, structured)
    }

    fn with_choice(&self, line: &str, model: Option<&str>, effort: Option<&str>) -> String {
        with_choice(line, model, effort)
    }

    fn command_choice(&self, command: &str) -> (Option<String>, Option<String>) {
        command_choice(command)
    }

    fn command_mode(&self, command: &str) -> Option<String> {
        command_mode(command)
    }

    fn fresh_line(&self, line: &str, id: &str) -> Option<String> {
        Some(super::built_line(driver(), line, Conversation::New(id), &[]))
    }

    /// A fork of the conversation that is never saved, with no tools: the original file does not change and the
    /// resume list gains no entry. `--tools` takes a list, so it goes last.
    fn summary_line(&self, line: &str, id: &str, prompt: &str, _file: Option<&Path>, _scratch: &Path) -> Option<String> {
        let run = ["--fork-session", "--no-session-persistence", "-p", prompt, "--tools", ""].map(str::to_owned);
        Some(super::built_line(driver(), line, Conversation::Resume(id), &run))
    }

    fn sets_mode_live(&self) -> bool {
        true
    }

    fn skip_mode(&self) -> Option<&'static str> {
        Some("bypassPermissions")
    }

    fn effort_needs_restart(&self) -> bool {
        true
    }

    fn launch(&self, inner: &Arc<Inner>, slot: &Slot, settings: &Settings) -> Result<(String, Box<dyn FoldApi>), RpcError> {
        let (id, held) = adapter::held_id(inner, slot)?;
        let resume = held && super::has_transcript(inner, &slot.session, Agent::Claude, &id);
        let line = adapter::structured_line(self, inner, slot, settings, &id, resume, STRUCTURED_FLAGS, line)?;
        Ok((line, Box::new(Fold { model: settings.model.map(str::to_owned), ..Fold::default() })))
    }
}

impl FoldApi for Fold {
    fn start(&mut self) -> Vec<Value> {
        vec![initialize(&format!("{INITIALIZE_REQUEST}{}", REQUESTS.fetch_add(1, Ordering::Relaxed)))]
    }

    fn apply(&mut self, items: &mut Transcript, record: &Value) -> (Vec<String>, Signal, Vec<Value>) {
        let (changed, signal) = Fold::apply(self, items, record);
        (changed, signal, Vec::new())
    }

    fn is_reply(&self, record: &Value) -> bool {
        record["type"] == "control_response"
    }

    /// claude takes a message written mid-turn as a queued command.
    fn steer(&self) -> Steer {
        Steer::Native
    }

    fn send(&mut self, text: &str, attachments: &Attachments) -> Vec<Value> {
        if self.catching_up {
            self.held.push((text.to_owned(), attachments.clone()));
            return Vec::new();
        }
        vec![user_message(text, attachments)]
    }

    fn held_messages(&self) -> usize {
        self.held.len()
    }

    fn drop_held(&mut self) -> bool {
        !std::mem::take(&mut self.held).is_empty()
    }

    fn caught_up(&mut self) -> Vec<Value> {
        self.catching_up = false;
        std::mem::take(&mut self.held).iter().map(|(text, attachments)| user_message(text, attachments)).collect()
    }

    /// claude skips a message whose `uuid` it already had, so this is safe only because each send makes a new item id, also one that sends
    /// the same words again.
    fn name_message(&self, record: &mut Value, id: &str) {
        if let Some(uuid) = id.strip_prefix(MESSAGE_ID) {
            record["uuid"] = uuid.into();
        }
    }

    fn take_unstarted(&mut self) -> Vec<String> {
        std::mem::take(&mut self.waiting)
    }

    fn message_text(&self, record: &Value) -> Option<String> {
        message_text(record).filter(|_| record["type"] == "user")
    }

    fn answer(&self, request: &str, held: &Value, allow: bool, message: Option<&str>, answers: Option<&BTreeMap<String, Vec<String>>>, mode: Option<&str>) -> Value {
        answer(request, held, allow, message, answers, mode)
    }

    /// claude allows on any answers, so a guest's answers go only with its allow. The end of a plan picks the mode the agent goes on in,
    /// which is the host's.
    fn guest_answer(&self, request: &str, held: &Value, tool: &ToolCall, answer: &adapter::GuestAnswer) -> Result<Value, &'static str> {
        if answer.allow && tool.name == PLAN_EXIT_TOOL {
            return Err("Only the host can approve a plan");
        }
        if !answer.allow && answer.answers.is_some() {
            return Err("A decline takes no answers");
        }
        Ok(self::answer(request, held, answer.allow, answer.message.as_deref(), answer.answers.as_ref(), None))
    }

    fn at_rest(&self) -> bool {
        !self.turn_open && self.stop_hooks_running == 0 && self.background.is_empty() && self.shells.is_empty() && self.commands.is_empty() && self.stream_message.is_none()
    }

    fn replay_sent(&mut self, record: &Value) -> Option<String> {
        if let (Some("set_model"), Some(id), Some(model)) = (record["request"]["subtype"].as_str(), record["request_id"].as_str(), record["request"]["model"].as_str()) {
            self.picks.push((id.to_owned(), model.to_owned()));
        }
        (record["type"] == "control_response").then(|| record["response"]["request_id"].as_str().map(str::to_owned)).flatten()
    }

    fn interrupt(&mut self) -> Vec<Value> {
        vec![interrupt(&format!("{INTERRUPT_REQUEST}{}", REQUESTS.fetch_add(1, Ordering::Relaxed)))]
    }

    fn stop_task(&mut self, items: &Transcript, call: &str) -> Result<Vec<Value>, String> {
        let task = items.get(call).and_then(|item| item.tool.as_ref()?.background.as_ref());
        Ok(task.map(|task| stop_task(&format!("stop-task-{}", REQUESTS.fetch_add(1, Ordering::Relaxed)), &task.id)).into_iter().collect())
    }

    fn take_news(&mut self) -> ModelNews {
        std::mem::take(&mut self.news)
    }

    fn set_mode(&mut self, mode: &str) -> Vec<Value> {
        vec![set_mode(&format!("{MODE_REQUEST}{}", REQUESTS.fetch_add(1, Ordering::Relaxed)), mode)]
    }

    /// claude takes an effort only at launch, so it gets the model alone.
    fn choose(&mut self, model: Option<&str>, _effort: Option<&str>) -> Vec<Value> {
        let Some(model) = model else { return Vec::new() };
        // Not from `REQUESTS`: a restarted daemon counts from the start again, and claude's answers to the earlier one still come.
        let id = format!("{MODEL_REQUEST}{}", sessions::new_uuid());
        let record = set_model(&id, model);
        self.picks.push((id, model.to_owned()));
        vec![record]
    }

    fn held_for(&self, _request: &str, tool_input: Value) -> Value {
        tool_input
    }

    /// Ending the process now ends the hook, and an `asyncRewake` hook's wake is lost with it.
    fn stop_hook_running(&self) -> bool {
        self.stop_hooks_running > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_mid_turn_is_written_at_once_as_claude_queues_it() {
        let mut fold = Fold::default();
        assert_eq!(FoldApi::steer(&fold), Steer::Native);
        let out = FoldApi::send(&mut fold, "also this", &Attachments::default());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["type"], "user");
    }

    #[test]
    fn a_past_conversation_is_titled_by_its_rename_else_the_persons_first_message() {
        let lines = [
            json!({"type": "user", "isMeta": true, "cwd": "/w/app-cow-ab12cd", "gitBranch": "main", "message": {"content": "harness"}}),
            json!({"type": "user", "message": {"content": "<command-name>/clear</command-name>"}}),
            json!({"type": "user", "gitBranch": "feat/x", "message": {"content": [{"type": "text", "text": "Fix the login page\nplease"}]}}),
            json!({"type": "assistant", "message": {"content": [{"type": "text", "text": "ok"}]}}),
            json!({"type": "user", "message": {"content": [{"type": "tool_result", "content": "done"}]}}),
            json!({"type": "user", "isSidechain": true, "message": {"content": "subagent"}}),
            json!({"type": "user", "message": {"content": "and the logout"}}),
        ];
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        let path = Path::new("/c/projects/-w/c-1.jsonl");
        let row = past_summary(path, &text, true).unwrap();
        assert_eq!(row, Summary { id: "c-1".into(), title: "Fix the login page".into(), turns: Some(2), branch: Some("feat/x".into()), folder: Some("/w/app-cow-ab12cd".into()) });
        assert_eq!(past_summary(path, &text, false).unwrap().turns, None, "a record read in part has no count");
        let renamed = format!("{text}{}\n", json!({"type": "custom-title", "customTitle": "Login work"}));
        assert_eq!(past_summary(path, &renamed, true).unwrap().title, "Login work");
        let empty = format!("{}\n", lines[0]);
        assert_eq!(past_summary(path, &empty, true), None, "nothing the person said: nothing to resume");
    }

    #[test]
    fn claude_lists_the_records_of_every_checkout_in_scope() {
        let config = tempfile::tempdir().unwrap();
        for (folder, file) in [("-d-repos-app-ab12cd", "a"), ("-d-repos-app-cow-zz99yy", "b"), ("-d-repos-other-ab12cd", "c"), ("-work-app", "d")] {
            let dir = config.path().join("projects").join(folder);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("{file}.jsonl")), "").unwrap();
            std::fs::write(dir.join("notes.txt"), "").unwrap();
        }
        let scope = Scope { folders: vec!["/work/app".into()], checkouts: vec!["/d/repos/app-zzzzzz".into(), "/d/repos/app-cow-zzzzzz".into()] };
        let mut found: Vec<String> = Store(config.path().to_owned()).candidates(&scope).iter().map(|p| p.file_stem().unwrap().to_string_lossy().into_owned()).collect();
        found.sort();
        assert_eq!(found, ["a", "b", "d"]);
    }

    #[test]
    fn mode_info_describes_each_mode_in_order() {
        let info = Adapter.mode_info();
        assert_eq!(info.iter().map(|m| m.value.as_str()).collect::<Vec<_>>(), MODES);
        let bypass = info.iter().find(|m| m.value == "bypassPermissions").unwrap();
        assert_eq!((bypass.label.as_str(), bypass.hint.as_str(), bypass.cycles, bypass.risky), ("Bypass permissions", "never asks", false, true));
    }

    /// A restarted daemon counts from the start again, and claude's answers to the earlier one still come.
    #[test]
    fn the_request_id_of_a_pick_does_not_come_from_a_count() {
        let id = |record: &Value| record["request_id"].as_str().unwrap().strip_prefix(MODEL_REQUEST).unwrap().to_owned();
        let mut fold = Fold::default();
        let ids = ["sonnet", "sonnet"].map(|model| id(&FoldApi::choose(&mut fold, Some(model), None)[0]));
        assert!(ids[0] != ids[1] && ids.iter().all(|id| id.parse::<u64>().is_err()), "{ids:?}");
    }

    #[test]
    fn the_fold_reports_the_mode_claude_names_and_the_changes_it_refuses_as_news() {
        let mut fold = Fold::default();
        let mut items = Transcript::default();
        fold.apply(&mut items, &json!({"type":"system","subtype":"init","model":"m","permissionMode":"plan"}));
        let news = FoldApi::take_news(&mut fold);
        assert_eq!((news.mode.as_deref(), news.refused), (Some("plan"), None));
        fold.apply(&mut items, &json!({"type":"control_response","response":{"subtype":"error","request_id":"mode-3","error":"not allowed"}}));
        assert_eq!(FoldApi::take_news(&mut fold).refused, Some((Refused::Mode, "not allowed".to_owned())));
        fold.apply(&mut items, &json!({"type":"control_response","response":{"subtype":"error","request_id":"model-4"}}));
        assert_eq!(FoldApi::take_news(&mut fold).refused, Some((Refused::Model, "claude refused the model".to_owned())));
        fold.apply(&mut items, &json!({"type":"control_response","response":{"subtype":"error","request_id":"interrupt-5","error":"x"}}));
        fold.apply(&mut items, &json!({"type":"control_response","response":{"subtype":"success","request_id":"mode-6"}}));
        assert_eq!(FoldApi::take_news(&mut fold), ModelNews::default());
    }

    #[test]
    fn setting_the_mode_writes_a_request_whose_error_reply_finds_its_way_back() {
        let records = FoldApi::set_mode(&mut Fold::default(), "plan");
        assert_eq!(records.len(), 1);
        assert_eq!(records[0]["request"]["mode"], "plan");
        assert!(records[0]["request_id"].as_str().unwrap().starts_with(MODE_REQUEST));
    }

    #[test]
    fn a_message_with_attachments_carries_their_paths_in_its_content() {
        let attachments = Attachments { images: vec!["/a/shot.png".into()], files: vec!["/a/n.md".into()], ..Attachments::default() };
        assert_eq!(user_message("look", &attachments)["message"]["content"], "look\n\n/a/shot.png\n/a/n.md");
        assert_eq!(user_message("hi", &Attachments::default())["message"]["content"], "hi");
    }

    fn fold(records: &[Value]) -> (Transcript, Vec<Signal>) {
        let mut items = Transcript::default();
        let mut fold = Fold::default();
        let signals = records.iter().map(|r| fold.apply(&mut items, r).1).collect();
        (items, signals)
    }

    /// t-dq3zdml1: claude streams a subagent's prompt as a user record of its Agent call. It is not the person's message,
    /// but the subagent's tool results still fill their rows.
    #[test]
    fn a_subagents_prompt_is_not_the_persons_message() {
        let (items, _) = fold(&[
            json!({"type": "user", "uuid": "p1", "parent_tool_use_id": "task1", "message": {"role": "user", "content": [{"type": "text", "text": "I need facts"}]}}),
            json!({"type": "user", "uuid": "p2", "isSidechain": true, "message": {"role": "user", "content": "Look around"}}),
            json!({"type": "assistant", "parent_tool_use_id": "task1", "message": {"id": "m2", "content": [{"type": "tool_use", "id": "g1", "name": "Grep", "input": {"pattern": "x"}}]}}),
            json!({"type": "user", "uuid": "r1", "parent_tool_use_id": "task1", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "g1", "content": "src/a.ts"}]}}),
        ]);
        assert!(items.items.iter().all(|i| i.kind != ItemKind::User), "no person's message: {:?}", items.items.iter().map(|i| (&i.id, i.kind)).collect::<Vec<_>>());
        assert_eq!(items.get("g1").and_then(|i| i.tool.as_ref()).map(|t| (t.status, t.output.as_str())), Some((ToolStatus::Done, "src/a.ts")));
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
        assert_eq!(signals[0], Signal::TurnBegan);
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
            json!({"type":"user","uuid":"u2","message":{"content":"<command-name>/context</command-name>"}}),
            json!({"type":"user","uuid":"u3","message":{"content":[{"type":"text","text":"real"}]}}),
        ]);
        assert_eq!(items.items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(), ["real"]);
    }

    /// Records shaped like a real claude 2.1 transcript (paths and names made up): harness messages, mid-turn
    /// deliveries, pasted images with their source record, and an image a tool answered.
    fn skill_body(name: &str) -> String {
        format!("Base directory for this skill: /home/me/.claude/skills/{name}\n\n# {name}\n\nDo the thing.")
    }

    /// Each shape is as claude 2.1 writes it: the stream sends the body `isSynthetic` with no ids, the file `isMeta` with
    /// the call's id (`sourceToolUseID`) or the slash command's record as its parent.
    #[test]
    fn a_loaded_skill_folds_into_its_call_or_command_and_is_never_the_persons_message() {
        let call = json!({"type": "assistant", "message": {"id": "m1", "content": [{"type": "tool_use", "id": "toolu_s", "name": "Skill", "input": {"skill": "review", "args": "PR 12"}}]}});
        let launched = json!({"type": "user", "uuid": "r1", "parentUuid": "a1", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_s", "content": "Launching skill: review"}]}});
        let after = json!({"type": "assistant", "message": {"id": "m2", "content": [{"type": "text", "text": "Reviewed."}]}});
        let only = |items: &Transcript| items.items.iter().map(|i| (i.id.clone(), i.kind)).collect::<Vec<_>>();

        let live = json!({"type": "user", "uuid": "b1", "isSynthetic": true, "message": {"role": "user", "content": [{"type": "text", "text": skill_body("review")}]}});
        let (items, _) = fold(&[call.clone(), launched.clone(), live, after.clone()]);
        assert_eq!(only(&items), [("toolu_s".to_owned(), ItemKind::Tool), ("m2:0".to_owned(), ItemKind::Assistant)], "the stream's body is no message");
        assert_eq!(items.get("toolu_s").unwrap().tool.as_ref().unwrap().output, skill_body("review"), "the call's row holds the Markdown");

        let file = json!({"type": "user", "uuid": "b1", "parentUuid": "r1", "isMeta": true, "sourceToolUseID": "toolu_s", "message": {"role": "user", "content": [{"type": "text", "text": skill_body("review")}]}});
        let (items, _) = fold(&[call, launched, file, after.clone()]);
        assert_eq!(items.items.len(), 2);
        assert_eq!(items.get("toolu_s").unwrap().tool.as_ref().unwrap().output, skill_body("review"));

        let typed = json!({"type": "user", "uuid": "c1", "origin": {"kind": "human"}, "message": {"role": "user", "content": "<command-message>review</command-message>\n<command-name>/review</command-name>\n<command-args>PR 12</command-args>"}});
        let loaded = json!({"type": "user", "uuid": "b2", "parentUuid": "c1", "isMeta": true, "message": {"role": "user", "content": [{"type": "text", "text": skill_body("review")}]}});
        let (items, _) = fold(&[typed, loaded, after.clone()]);
        let row = items.get("c1").expect("the command's row");
        let event = row.event.as_ref().unwrap();
        assert_eq!((row.kind, event.kind, event.summary.as_str(), row.text.clone()), (ItemKind::Event, EventKind::Skill, "/review PR 12", skill_body("review")));
        assert_eq!(items.items.len(), 2, "one skill row and the answer");

        let built_in = json!({"type": "user", "uuid": "c2", "message": {"role": "user", "content": "<command-name>/context</command-name>\n<command-message>context</command-message>\n<command-args></command-args>"}});
        let (items, _) = fold(&[built_in, after]);
        assert_eq!(items.items.len(), 1, "a command with no skill body still shows nothing");
    }

    fn harness_fixture() -> Transcript {
        let records: Vec<Value> = include_str!("fixtures/claude-harness.jsonl").lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        fold(&records).0
    }

    #[test]
    fn a_subagents_records_name_the_call_that_started_it() {
        let (items, _) = fold(&[
            json!({"type": "assistant", "message": {"id": "m1", "content": [{"type": "tool_use", "id": "task1", "name": "Task", "input": {"description": "Find the limiter", "prompt": "..."}}]}}),
            json!({"type": "assistant", "parent_tool_use_id": "task1", "message": {"id": "m2", "content": [{"type": "tool_use", "id": "g1", "name": "Grep", "input": {"pattern": "rateLimit"}}]}}),
            json!({"type": "user", "parent_tool_use_id": "task1", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "g1", "content": "src/a.ts"}]}}),
        ]);
        assert_eq!(items.get("task1").unwrap().parent, None);
        assert_eq!(items.get("g1").unwrap().parent.as_deref(), Some("task1"));
    }

    /// t-ab9sb0l6: the records claude 2.1.346 sent for a Bash call run in the background, then stopped.
    #[test]
    fn a_background_shell_ends_its_call_at_once_and_runs_on_as_the_calls_background_task() {
        let call = json!({"type": "assistant", "message": {"id": "m1", "content": [{"type": "tool_use", "id": "sh", "name": "Bash", "input": {"command": "zensical serve", "description": "Start the preview", "run_in_background": true}}]}});
        let started = json!({"type": "system", "subtype": "task_started", "task_id": "b3f", "tool_use_id": "sh", "is_backgrounded": true, "task_type": "local_bash"});
        let launched = json!({"type": "user", "tool_use_result": {"backgroundTaskId": "b3f", "backgroundOutputPath": "/tmp/tasks/b3f.output"}, "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "sh", "content": "Command running in background with ID: b3f."}]}});
        let (items, _) = fold(&[call.clone(), started.clone(), launched.clone()]);
        let tool = items.get("sh").and_then(|i| i.tool.clone()).unwrap();
        assert_eq!(tool.status, ToolStatus::Done, "the call is done once claude answers it, so its group stops spinning");
        let task = tool.background.unwrap();
        assert_eq!((task.id.as_str(), task.status, task.output_file.as_deref()), ("b3f", BackgroundStatus::Running, Some("/tmp/tasks/b3f.output")));

        let killed = json!({"type": "system", "subtype": "task_updated", "task_id": "b3f", "patch": {"status": "killed", "end_time": 1}});
        let notified = json!({"type": "system", "subtype": "task_notification", "task_id": "b3f", "tool_use_id": "sh", "status": "stopped", "output_file": "/tmp/tasks/b3f.output", "summary": "Start the preview", "duration_ms": 4657});
        let (items, _) = fold(&[call.clone(), started.clone(), launched.clone(), killed, notified]);
        let task = items.get("sh").and_then(|i| i.tool.clone()).and_then(|t| t.background).unwrap();
        assert_eq!((task.status, task.duration_ms, task.exit_code), (BackgroundStatus::Stopped, Some(4657), None), "task_updated ends it and the notification fills in");

        let failed = json!({"type": "system", "subtype": "task_notification", "task_id": "b3f", "tool_use_id": "sh", "status": "failed", "summary": "Background command \"Start the preview\" failed with exit code 3", "duration_ms": 2013});
        let (items, _) = fold(&[call, started, launched, failed]);
        let task = items.get("sh").and_then(|i| i.tool.clone()).and_then(|t| t.background).unwrap();
        assert_eq!((task.status, task.exit_code), (BackgroundStatus::Failed, Some(3)));
    }

    #[test]
    fn a_background_shell_read_again_from_the_file_ends_as_written_or_is_lost() {
        let call = |id: &str| json!({"type": "assistant", "message": {"id": format!("m-{id}"), "content": [{"type": "tool_use", "id": id, "name": "Bash", "input": {"command": "sleep 9", "run_in_background": true}}]}});
        let launched = |id: &str| json!({"type": "user", "toolUseResult": {"backgroundTaskId": format!("t-{id}"), "backgroundOutputPath": format!("/tmp/{id}.output")}, "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "content": "Command running in background"}]}});
        let ended = json!({"type": "user", "origin": {"kind": "task-notification"}, "message": {"role": "user", "content": "<task-notification>\n<task-id>t-a</task-id>\n<tool-use-id>a</tool-use-id>\n<status>completed</status>\n<summary>Background command \"sleep 9\" completed (exit code 0)</summary>\n</task-notification>"}});
        let lines = [call("a"), launched("a"), ended, call("b"), launched("b")].iter().map(Value::to_string).collect::<Vec<_>>().join("\n");
        let transcript = load(&lines);
        let task = |id: &str| transcript.get(id).and_then(|i| i.tool.clone()).and_then(|t| t.background).unwrap();
        assert_eq!((task("a").status, task("a").exit_code), (BackgroundStatus::Completed, Some(0)));
        assert_eq!(task("b").status, BackgroundStatus::Lost, "nothing will say how it ended");
        assert_eq!(transcript.get("b").and_then(|i| i.tool.as_ref()).map(|t| t.status), Some(ToolStatus::Done));
    }

    #[test]
    fn the_history_tells_when_claude_got_a_message() {
        let user = |id: &str, extra: Value| {
            let mut record = json!({"type": "user", "uuid": id, "message": {"role": "user", "content": "go on"}});
            record.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            record.to_string()
        };
        let text = [user("dated", json!({"timestamp": "1970-01-01T00:00:00.030Z"})), user("bare", json!({}))].join("\n");
        assert_eq!(Adapter.fold_history("s", Path::new("c.jsonl"), &text).recorded_at, std::collections::HashMap::from([("dated".to_owned(), 30)]));
    }

    #[test]
    fn stop_task_names_claudes_task() {
        let record = stop_task("st-1", "b3f");
        assert_eq!((record["request"]["subtype"].as_str(), record["request"]["task_id"].as_str()), (Some("stop_task"), Some("b3f")));
    }

    /// t-hzkephj5: the records claude 2.1.341 sent for a subagent run in the background.
    #[test]
    fn a_background_subagent_runs_past_its_launch_result_until_claude_says_it_ended() {
        let call = |id: &str| json!({"type": "assistant", "message": {"id": format!("m-{id}"), "content": [{"type": "tool_use", "id": id, "name": "Agent", "input": {"description": "Watch the deploy", "run_in_background": true}}]}});
        let started = |id: &str| json!({"type": "system", "subtype": "task_started", "task_id": "a1", "tool_use_id": id, "is_backgrounded": true, "task_type": "local_agent"});
        let launched = |id: &str| json!({"type": "user", "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "content": [{"type": "text", "text": "Async agent launched successfully."}]}]}});
        let ended = |id: &str, status: &str| json!({"type": "system", "subtype": "task_notification", "task_id": "a1", "tool_use_id": id, "status": status, "summary": "Rollout finished"});
        let status = |items: &Transcript, id: &str| items.get(id).unwrap().tool.as_ref().unwrap().status;

        let mut items = Transcript::default();
        let mut stream = Fold::default();
        stream.apply(&mut items, &call("bg"));
        stream.apply(&mut items, &started("bg"));
        let (changed, _) = stream.apply(&mut items, &launched("bg"));
        assert_eq!((changed, status(&items, "bg")), (vec!["bg".to_owned()], ToolStatus::Running), "the launch result does not end it");
        let (_, signal) = stream.apply(&mut items, &json!({"type": "result", "subtype": "success", "result": "ok"}));
        assert!(matches!(signal, Signal::TurnDone { .. }));
        assert_eq!(status(&items, "bg"), ToolStatus::Running, "it outlives its turn");
        stream.apply(&mut items, &json!({"type": "system", "subtype": "task_notification", "task_id": "b1", "tool_use_id": "inner", "status": "completed"}));
        let (changed, _) = stream.apply(&mut items, &ended("bg", "completed"));
        assert_eq!(changed, vec!["bg".to_owned()]);
        let tool = items.get("bg").unwrap().tool.clone().unwrap();
        assert_eq!((tool.status, tool.output.as_str()), (ToolStatus::Done, "Rollout finished"));

        stream.apply(&mut items, &call("bad"));
        stream.apply(&mut items, &started("bad"));
        stream.apply(&mut items, &launched("bad"));
        stream.apply(&mut items, &ended("bad", "failed"));
        assert_eq!(status(&items, "bad"), ToolStatus::Failed);

        let (items, _) = fold(&[call("fg"), json!({"type": "system", "subtype": "task_started", "tool_use_id": "fg", "is_backgrounded": false}), launched("fg")]);
        assert_eq!(status(&items, "fg"), ToolStatus::Done, "a subagent in the foreground ends with its result");
    }

    /// t-tjw6gzk0: the transcript file's forms, as claude 2.1.341 wrote them, and the tokens of the stream's progress.
    #[test]
    fn a_background_subagent_read_again_from_the_file_ends_as_written_or_is_lost_not_done() {
        let call = |id: &str| json!({"type": "assistant", "message": {"id": format!("m-{id}"), "content": [{"type": "tool_use", "id": id, "name": "Agent", "input": {"description": "Sleep briefly", "run_in_background": true}}]}});
        let launched = |id: &str| json!({"type": "user", "toolUseResult": {"isAsync": true, "status": "async_launched"}, "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "content": [{"type": "text", "text": "Async agent launched successfully."}]}]}});
        let notified = |id: &str| {
            let text = format!(
                "<task-notification>\n<task-id>a1</task-id>\n<tool-use-id>{id}</tool-use-id>\n<status>completed</status>\n<summary>Agent \"Sleep briefly\" finished</summary>\n<result>done</result>\n<usage><subagent_tokens>22206</subagent_tokens><tool_uses>1</tool_uses></usage>\n</task-notification>"
            );
            json!({"type": "user", "uuid": format!("u-{id}"), "origin": {"kind": "task-notification"}, "message": {"role": "user", "content": text}})
        };
        let text = |records: &[Value]| records.iter().map(Value::to_string).collect::<Vec<_>>().join("\n");
        let tool = |t: &Transcript, id: &str| t.get(id).unwrap().tool.clone().unwrap();

        let ended = load(&text(&[call("done"), launched("done"), notified("done")]));
        let done = tool(&ended, "done");
        assert_eq!((done.status, done.output.as_str(), done.tokens), (ToolStatus::Done, "done", Some(22206)));

        let cut = load(&text(&[call("cut"), launched("cut")]));
        assert_eq!(tool(&cut, "cut").status, ToolStatus::Lost, "no process of ours runs it: lost, not done");

        let (items, _) = fold(&[call("fg"), json!({"type": "system", "subtype": "task_progress", "tool_use_id": "fg", "usage": {"total_tokens": 17790, "tool_uses": 1}})]);
        assert_eq!(tool(&items, "fg").tokens, Some(17790), "a running subagent's tokens so far");
    }

    #[test]
    fn a_plan_approved_with_a_mode_sets_it_with_the_allow_and_a_decline_never_does() {
        let plan = json!({"plan": "1. Add the table"});
        let approved = answer("r1", &plan, true, None, None, Some("acceptEdits"));
        let response = &approved["response"]["response"];
        assert_eq!((response["behavior"].as_str(), response["updatedInput"].clone()), (Some("allow"), plan.clone()));
        assert_eq!(response["updatedPermissions"], json!([{"type": "setMode", "mode": "acceptEdits", "destination": "session"}]));
        let kept = answer("r1", &plan, false, Some("Split step 1"), None, Some("acceptEdits"));
        assert_eq!((kept["response"]["response"]["message"].as_str(), kept["response"]["response"].get("updatedPermissions")), (Some("Split step 1"), None));
    }

    #[test]
    fn an_interrupt_is_an_event_and_answers_fill_ask_user_question() {
        let (items, _) = fold(&[json!({"type": "user", "uuid": "u1", "message": {"role": "user", "content": "[Request interrupted by user]"}})]);
        let item = items.get("u1").expect("the interrupt is kept");
        assert_eq!(item.event.as_ref().map(|e| e.kind), Some(EventKind::Interrupted));
        let input = json!({"questions": [{"question": "Which database?", "options": [{"label": "Postgres"}, {"label": "SQLite"}], "multiSelect": true}]});
        let answers = [("Which database?".to_owned(), vec!["Postgres".to_owned(), "SQLite".to_owned()])].into();
        let record = answer("r1", &input, false, None, Some(&answers), None);
        assert_eq!(record["response"]["response"]["behavior"], "allow", "an answer lets the question tool finish");
        assert_eq!(record["response"]["response"]["updatedInput"]["answers"], json!({"Which database?": "Postgres, SQLite"}));
        assert_eq!(record["response"]["response"]["updatedInput"]["questions"], input["questions"]);
    }

    /// t-2vi9mqb6: claude 2.1.345's reset names an id it never writes; the next turn's `init` names the conversation to
    /// resume. Each `init` that names another conversation than the one before it reports it, and no other does.
    #[test]
    fn the_conversation_to_resume_after_a_clear_is_the_one_the_next_init_names() {
        let mut fold = Fold::default();
        let mut items = Transcript::default();
        let init = |id: &str| json!({"type": "system", "subtype": "init", "session_id": id});
        fold.apply(&mut items, &init("c1"));
        assert_eq!(fold.news.conversation.take(), None, "the process started on the conversation the place holds");
        fold.apply(&mut items, &init("c1"));
        assert_eq!(fold.news.conversation.take(), None, "a turn in the same conversation reports nothing");
        let (_, signal) = fold.apply(&mut items, &json!({"type": "conversation_reset", "new_conversation_id": "c-ghost", "uuid": "c-ghost", "trigger": "clear", "session_id": "c1"}));
        assert_eq!((signal, fold.news.conversation.take()), (Signal::None, None), "the reset's id is never adopted");
        let (_, signal) = fold.apply(&mut items, &init("c2"));
        assert_eq!((signal, fold.news.conversation.take().as_deref()), (Signal::TurnBegan, Some("c2")), "the turn still begins");
    }

    /// Records as claude 2.1.341 streams them for `/clear` and `/compact` (t-pchklviz): a reset row with the new id to
    /// resume, and each command's output in its row rather than nowhere.
    #[test]
    fn clear_draws_a_cleared_row_and_moves_the_id_and_a_commands_output_fills_its_row() {
        let reset = json!({"type": "conversation_reset", "new_conversation_id": "c2", "uuid": "c2", "trigger": "clear", "session_id": "c1"});
        let (items, signals) = fold(&[reset]);
        assert_eq!(signals, [Signal::None], "the reset's id is not the conversation claude goes on in (t-2vi9mqb6)");
        let cleared = &items.items[0];
        assert_eq!((cleared.kind, cleared.event.as_ref().map(|e| (e.kind, e.summary.as_str()))), (ItemKind::Event, Some((EventKind::Cleared, "Context cleared"))));

        let stdout =
            |uuid: &str, text: &str| json!({"type": "user", "uuid": uuid, "isReplay": true, "message": {"role": "user", "content": format!("<local-command-stdout>{text}</local-command-stdout>")}});
        let mut items = Transcript::default();
        items.entry("local-1", || skills::command_item("local-1", "/compact"));
        Fold::default().apply(&mut items, &stdout("u1", "Compacted "));
        assert_eq!(items.items.len(), 1, "the output joins the row, no message of its own");
        assert_eq!(items.items[0].text, "Compacted");

        let typed = json!({"type": "user", "uuid": "u2", "message": {"role": "user", "content": "<command-name>/clear</command-name>\n<command-message>clear</command-message>\n<command-args></command-args>"}});
        let (items, _) = fold(&[typed]);
        let kinds: Vec<_> = items.items.iter().map(|i| i.event.as_ref().map(|e| (e.kind, e.summary.clone()))).collect();
        assert_eq!(kinds, [Some((EventKind::Cleared, "Context cleared".into()))], "a clear read back from claude's file draws its divider");
    }

    /// Records as claude 2.1.339 writes them with `--include-hook-events` (t-yf2qxa6x): an `asyncRewake` Stop hook that
    /// exits 2 after the turn's result starts a turn of its own, and only its hook event carries the feedback.
    #[test]
    fn an_async_stop_hook_s_feedback_shows_and_begins_a_turn_and_an_in_turn_one_shows_once() {
        let hook = |uuid: &str| json!({"type": "system", "subtype": "hook_response", "hook_name": "Stop", "hook_event": "Stop", "output": "Reply with BANANA.\n", "stdout": "", "stderr": "Reply with BANANA.\n", "exit_code": 2, "outcome": "error", "uuid": uuid});
        let said = |id: &str, text: &str| json!({"type": "assistant", "message": {"id": id, "content": [{"type": "text", "text": text}]}});
        let result = |text: &str| json!({"type": "result", "subtype": "success", "is_error": false, "result": text});
        let init = json!({"type": "system", "subtype": "init", "session_id": "c1"});

        let (items, signals) = fold(&[init.clone(), said("m1", "ok"), result("ok"), hook("h1"), init.clone(), said("m2", "BANANA"), result("BANANA")]);
        assert_eq!(signals, [Signal::TurnBegan, Signal::None, Signal::TurnDone { error: None }, Signal::None, Signal::TurnBegan, Signal::None, Signal::TurnDone { error: None }]);
        let shown: Vec<_> = items.items.iter().map(|i| (i.kind, i.event.as_ref().map(|e| e.summary.clone()))).collect();
        assert_eq!(shown, [(ItemKind::Assistant, None), (ItemKind::Event, Some("Woken: Reply with BANANA.".into())), (ItemKind::Assistant, None)]);

        let feedback =
            json!({"type": "user", "uuid": "u2", "isSynthetic": true, "message": {"role": "user", "content": [{"type": "text", "text": "Stop hook feedback:\n[hook.sh]: Reply with BANANA.\n"}]}});
        let (items, _) = fold(&[init, said("m1", "ok"), hook("h1"), feedback, said("m2", "BANANA"), result("BANANA")]);
        let events: Vec<_> = items.items.iter().filter(|i| i.kind == ItemKind::Event).map(|i| i.id.as_str()).collect();
        assert_eq!(events, ["u2"], "a hook inside the turn shows once, from claude's own feedback record");
    }

    /// t-mj8obj76: an asyncRewake Stop hook (the orchestrator's `bin/orc wait`) wakes the agent by exiting 2, and claude
    /// 2.1.345 files that as a "blocking error". The records are from a real transcript: the live hook event, and the
    /// task notification claude writes to its file. Both are one quiet wake row whose opened text keeps the feedback.
    #[test]
    fn a_stop_hook_that_wakes_the_agent_is_a_quiet_wake_row_not_a_failure() {
        let stderr = "orc wait: something changed. Run the monitoring pass in AGENTS.md.\nktrlr-themes: busy -> ready\n";
        let live = json!({"type": "system", "subtype": "hook_response", "hook_name": "Stop", "hook_event": "Stop", "output": stderr, "stdout": "", "stderr": stderr, "exit_code": 2, "outcome": "error", "uuid": "h1"});
        let filed = json!({"parentUuid": "9d151827", "type": "user", "uuid": "f35a5369", "origin": {"kind": "task-notification", "producer": "session-task"}, "promptSource": "system",
            "message": {"role": "user", "content": "<task-notification>\n<summary>Stop hook feedback</summary>\n</task-notification>\n<system-reminder>\nStop hook blocking error from command \"Stop\": orc wait: something changed. Run the monitoring pass in AGENTS.md.\nktrlr-themes: busy -> ready\ninbox: 1 unread\n\n</system-reminder>"}});
        for (record, summary) in [(live, "Woken: ktrlr-themes ready"), (filed, "Woken: ktrlr-themes ready, inbox: 1 unread")] {
            let (items, _) = fold(&[record.clone()]);
            let row = &items.items[0];
            let event = row.event.clone().unwrap_or_else(|| panic!("no event row: {record}"));
            assert_eq!((row.kind, event.kind, event.summary.as_str(), event.failed), (ItemKind::Event, EventKind::Hook, summary, false), "{record}");
            assert!(row.text.contains("orc wait: something changed"), "the opened row keeps what the hook said: {}", row.text);
        }
        assert_eq!(wake_summary("[hook.sh]: Reply with BANANA.\n"), "Woken: Reply with BANANA.");
        assert_eq!(wake_summary("  \n"), "Woken by a Stop hook");
    }

    /// t-7vt5xrsz: the lines as claude 2.1 writes them after a Read of an image it shrank, from the stream and from its file.
    #[test]
    fn the_note_claude_adds_to_a_shrunk_image_is_not_the_persons_message() {
        let note = "[Image: original 3200x600, displayed at 2576x483. Multiply coordinates by 1.24 to map to original image.]";
        let call =
            json!({"type": "assistant", "message": {"id": "m1", "role": "assistant", "content": [{"type": "tool_use", "id": "toolu_r", "name": "Read", "input": {"file_path": "/w/wide.png"}}]}});
        let image = json!({"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo="}});
        let result = json!({"type": "user", "uuid": "r1", "parent_tool_use_id": null, "message": {"role": "user", "content": [{"tool_use_id": "toolu_r", "type": "tool_result", "content": [image]}]}});
        let stream = json!({"type": "user", "parent_tool_use_id": null, "uuid": "n1", "isSynthetic": true, "message": {"role": "user", "content": [{"type": "text", "text": note}]}});
        let file = json!({"type": "user", "uuid": "n2", "parentUuid": "r1", "isMeta": true, "promptId": "p1", "message": {"role": "user", "content": note}});
        for line in [stream, file] {
            let (items, _) = fold(&[call.clone(), result.clone(), line.clone()]);
            let kinds: Vec<_> = items.items.iter().map(|i| (i.id.as_str(), i.kind)).collect();
            assert_eq!(kinds, [("toolu_r", ItemKind::Tool)], "{line}");
        }
    }

    /// t-gl6xmkls: a message that carried the person's `!command` runs reads back as their rows, then the words.
    #[test]
    fn a_message_with_shell_runs_reads_back_as_the_runs_and_the_words() {
        let content = "<bash-input>git status</bash-input>\n<bash-stdout>clean</bash-stdout><bash-stderr></bash-stderr>\n\nwhat now?";
        let (items, _) = fold(&[json!({"type":"user","uuid":"u1","message":{"role":"user","content":content}})]);
        let rows: Vec<_> = items.items.iter().map(|i| (i.id.as_str(), i.kind)).collect();
        assert_eq!(rows, [("u1-shell-0", ItemKind::Tool), ("u1", ItemKind::User)]);
        let tool = items.items[0].tool.clone().unwrap();
        assert_eq!((tool.name.as_str(), tool.input["command"].as_str(), tool.output.as_str(), tool.status), ("!", Some("git status"), "clean", ToolStatus::Done));
        assert_eq!(items.items[1].text, "what now?");
    }

    #[test]
    fn harness_messages_are_events_not_the_persons_words() {
        let items = harness_fixture();
        let row = |id: &str| items.get(id).unwrap_or_else(|| panic!("no item {id}"));
        let event = |id: &str| {
            let item = row(id);
            assert_eq!(item.kind, ItemKind::Event, "{id}");
            let event = item.event.clone().unwrap();
            (event.kind, event.summary, event.failed)
        };
        assert_eq!(event("tn1"), (EventKind::Task, "Background command \"Retry self-clear\" failed with exit code 1".into(), true));
        assert!(row("tn1").text.contains("<output-file>"), "the raw message stays for the opened row");
        assert_eq!(event("q1"), (EventKind::Task, "Agent \"Scan the repo\" completed".into(), false));
        assert_eq!(event("q4"), (EventKind::Message, "Message from demo-orchestrator: Please rebase before you push.".into(), false));
        assert_eq!(event("sr2"), (EventKind::Reminder, "Plan mode".into(), false));
        assert_eq!(event("hook1"), (EventKind::Hook, "Woken: Run the formatter before you stop.".into(), false));
        assert_eq!(event("cmp1").0, EventKind::Compacted);
        assert_eq!(event("bi1"), (EventKind::Command, "! git status".into(), false));
        assert_eq!(event("bo1"), (EventKind::Command, "Output: On branch main".into(), false));
        assert!(items.get("q3").is_none() && items.get("sr1").is_none(), "a coordinator's note and a meta reminder stay hidden");
        assert_eq!((row("mix").kind, row("mix").text.as_str()), (ItemKind::User, "Fix the build."), "a reminder claude appended is not the person's text");
        assert_eq!(row("q2").kind, ItemKind::User, "a message the person sent mid-turn is theirs");
    }

    #[test]
    fn pasted_images_and_tool_images_are_refs_the_daemon_can_read() {
        let items = harness_fixture();
        let pasted = &items.get("img1").unwrap().images;
        assert_eq!(pasted.len(), 1);
        assert_eq!(
            (pasted[0].name.as_str(), pasted[0].path.as_deref(), pasted[0].media_type.as_str(), pasted[0].available),
            ("Shot 2026-12-05.png", Some("/Users/demo/Pictures/Shot 2026-12-05.png"), "image/png", true),
            "the source record names its parent's image"
        );
        assert_eq!(items.get("q2").unwrap().images[0].name, "Image #3");
        let read = &items.get("toolu_read").unwrap().images;
        assert_eq!(read.len(), 1, "a Read of a PNG shows the image");
        assert_eq!(read[0].id, pasted[0].id, "the same bytes are one image");
        assert!(items.images.source(&read[0].id).unwrap().read().is_ok());
        let missing = &items.get("path1").unwrap().images;
        assert_eq!((missing.len(), missing[0].available, missing[0].name.as_str()), (1, true, "missing.png"), "a pasted path that is gone is still named");
    }

    #[test]
    fn a_failed_turn_reports_its_error() {
        let (_, signals) = fold(&[json!({"type":"result","subtype":"error_during_execution","is_error":true})]);
        assert_eq!(signals[0], Signal::TurnDone { error: Some("error_during_execution".into()) });
    }

    /// claude 2.1.358 answers the interrupt before it ends the turn, with the same subtype as a turn that failed.
    #[test]
    fn a_turn_that_ktrlr_interrupted_ends_without_an_error() {
        let taken = json!({"type": "control_response", "response": {"subtype": "success", "request_id": "interrupt-4", "response": {"still_queued": []}}});
        let ended = |reason: &str| json!({"type": "result", "subtype": "error_during_execution", "is_error": true, "terminal_reason": reason});
        let failed = Signal::TurnDone { error: Some("error_during_execution".into()) };
        for reason in ["aborted_streaming", "aborted_tools"] {
            let (_, signals) = fold(&[taken.clone(), ended(reason), ended(reason)]);
            assert_eq!(signals[1..], [Signal::TurnDone { error: None }, Signal::TurnDone { error: Some("error_during_execution".into()) }], "{reason}: one interrupt ends one turn");
        }
        let older = json!({"type": "result", "subtype": "error_during_execution", "is_error": true});
        assert_eq!(fold(&[taken.clone(), older]).1[1], Signal::TurnDone { error: None }, "a claude that gives no reason");
        assert_eq!(fold(&[taken.clone(), ended("model_error")]).1[1], failed, "the turn failed before the interrupt reached it");
        let said = json!({"type": "result", "subtype": "success", "is_error": true, "result": "API Error: overloaded", "terminal_reason": "aborted_streaming"});
        assert_eq!(fold(&[taken, said]).1[1], Signal::TurnDone { error: Some("API Error: overloaded".into()) }, "an error with words of its own");
    }

    #[test]
    fn long_tool_output_is_clipped_on_a_char_boundary() {
        let text = "é".repeat(MAX_OUTPUT);
        let clipped = clip(&text, MAX_OUTPUT);
        assert!(clipped.len() < text.len() && clipped.contains("more bytes"));
    }

    #[test]
    fn a_mode_comes_from_the_flags_or_the_newest_record() {
        assert_eq!(command_mode("claude --dangerously-skip-permissions").as_deref(), Some("bypassPermissions"));
        assert_eq!(command_mode("claude --permission-mode plan --dangerously-skip-permissions").as_deref(), Some("plan"));
        assert_eq!(command_mode("claude --permission-mode=manual").as_deref(), Some("default"));
        assert_eq!(command_mode("claude --model opus"), None);
        let text = [
            json!({"type": "permission-mode", "permissionMode": "bypassPermissions"}),
            json!({"type": "user", "permissionMode": "bypassPermissions", "message": {"content": "hi"}}),
            json!({"type": "assistant", "message": {"content": []}}),
            json!({"type": "user", "permissionMode": "plan", "message": {"content": "next"}}),
            json!({"type": "assistant", "message": {"content": []}}),
        ]
        .map(|r| r.to_string())
        .join("\n");
        assert_eq!(
            transcript_mode_at(&text).map(|(mode, end)| (mode, end as usize)),
            Some(("plan".to_owned(), text.find("\"next\"").and_then(|at| text[at..].find('\n').map(|nl| at + nl + 1)).unwrap())),
            "the offset ends the plan line, before the reply after it"
        );
        assert_eq!(transcript_mode_at("{\"type\":\"user\"}"), None);
    }

    #[test]
    fn a_mode_replaces_the_commands_permission_flags_and_keeps_the_rest() {
        let command = "claude --settings '{\"a\":  1}' --dangerously-skip-permissions --permission-mode plan";
        assert_eq!(with_mode(command, Some("acceptEdits"), false), "claude --settings '{\"a\":  1}' --permission-mode acceptEdits --allow-dangerously-skip-permissions");
        assert_eq!(with_mode("claude", Some("plan"), false), "claude --permission-mode plan");
        assert_eq!(with_mode("claude", Some("bypassPermissions"), false), "claude --permission-mode bypassPermissions --allow-dangerously-skip-permissions");
        assert_eq!(with_mode("claude", Some("plan"), true), "claude --permission-mode plan --allow-dangerously-skip-permissions");
        assert_eq!(with_mode("claude --dangerously-skip-permissions", None, true), "claude --dangerously-skip-permissions --allow-dangerously-skip-permissions");
        assert_eq!(with_mode("claude", None, false), "claude");
    }

    #[test]
    fn initialize_lists_built_ins_as_commands_and_the_rest_as_skills_without_mcp_prompts_or_internals() {
        let answer = json!({"commands": [
            {"name": "compact", "description": "Clear history but keep a summary", "argumentHint": "<instructions>", "builtin": true},
            {"name": "review", "description": "Review a PR (user)", "descriptionEnding": " (user)", "argumentHint": ""},
            {"name": "solidcraft:model-part (MCP)", "description": "Model a part"},
            {"name": "__remote-workflow", "description": "internal", "builtin": true},
        ]});
        let commands = commands_of(&answer);
        assert_eq!(commands.len(), 2, "{commands:?}");
        assert_eq!((commands[0].kind.as_str(), commands[0].insert.as_str(), commands[0].hint.as_deref()), ("command", "/compact", Some("<instructions>")));
        assert_eq!((commands[1].kind.as_str(), commands[1].description.as_str(), commands[1].hint.as_deref()), ("skill", "Review a PR", None));
    }

    #[test]
    fn a_model_and_effort_come_from_the_flags_or_the_newest_assistant_record() {
        assert_eq!(command_choice("claude --model opus --effort=high"), (Some("opus".to_owned()), Some("high".to_owned())));
        assert_eq!(command_choice("claude"), (None, None));
        let text = [
            json!({"type": "assistant", "message": {"model": "claude-opus-4-8", "content": []}}),
            json!({"type": "user", "message": {"content": "next"}}),
            json!({"type": "assistant", "message": {"model": "claude-sonnet-5-5", "content": []}}),
            json!({"type": "assistant", "message": {"model": "<synthetic>", "content": []}}),
        ]
        .map(|r| r.to_string())
        .join("\n");
        assert_eq!(transcript_model(&text).as_deref(), Some("claude-sonnet-5-5"));
        assert_eq!(transcript_model("{\"type\":\"user\"}"), None);
    }

    #[test]
    fn a_model_and_effort_replace_the_commands_and_keep_the_rest() {
        let command = "claude --settings '{\"a\":  1}' --model opus --effort low";
        assert_eq!(with_choice(command, Some("sonnet"), Some("high")), "claude --settings '{\"a\":  1}' --model sonnet --effort high");
        assert_eq!(with_choice(command, None, Some("max")), "claude --settings '{\"a\":  1}' --model opus --effort max");
        assert_eq!(with_choice("claude", Some("claude-opus-4-8[1m]"), None), "claude --model 'claude-opus-4-8[1m]'");
        assert_eq!(with_choice("claude", None, None), "claude");
    }

    #[test]
    fn the_initialize_reply_lists_the_current_models_and_the_init_record_names_the_model() {
        let mut fold = Fold::default();
        let mut items = Transcript::default();
        let reply = json!({"type": "control_response", "response": {"subtype": "success", "request_id": "init-1", "response": {"models": [
            {"value": "default", "resolvedModel": "claude-opus-4-8", "displayName": "Default (recommended)", "description": "Opus 4.8 \u{b7} Best for everyday, complex tasks", "supportsEffort": true, "supportedEffortLevels": ["low", "high"]},
            {"value": "opus", "resolvedModel": "claude-opus-4-8", "displayName": "Opus 4.8", "description": "For complex work"},
            {"value": "haiku", "resolvedModel": "claude-haiku-4", "displayName": "Haiku 4", "description": "Haiku 4 \u{b7} Fastest", "supportsEffort": false},
            {"value": "old", "displayName": "Old", "overflow": true}
        ]}}});
        fold.apply(&mut items, &reply);
        fold.apply(&mut items, &json!({"type": "system", "subtype": "init", "session_id": "s", "model": "claude-opus-4-8"}));
        let models = fold.news.models.take().unwrap();
        assert_eq!(
            models.iter().map(|m| (m.value.as_str(), m.label.as_str(), m.efforts.len())).collect::<Vec<_>>(),
            [("default", "Default (recommended)", 2), ("opus", "Opus 4.8", 0), ("haiku", "Haiku 4", 0)]
        );
        assert_eq!(models[0].resolved.as_deref(), Some("claude-opus-4-8"));
        let runs: Vec<Option<&str>> = models.iter().map(|m| m.runs.as_deref()).collect();
        assert_eq!(runs, [Some("Opus 4.8"), None, None], "only a label that does not name its model gets the name the description leads with");
        assert_eq!(fold.news.model.as_deref(), Some("claude-opus-4-8"));
    }

    #[test]
    fn the_main_threads_last_call_fills_the_context_and_the_result_names_its_window() {
        let mut fold = Fold::default();
        let mut items = Transcript::default();
        let usage = |input: u64, created: u64, read: u64| json!({"input_tokens": input, "cache_creation_input_tokens": created, "cache_read_input_tokens": read, "output_tokens": 9});
        fold.apply(&mut items, &json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "m1", "model": "claude-opus-5-5", "content": [], "usage": usage(2, 1000, 29000)}}));
        fold.apply(&mut items, &json!({"type": "assistant", "parent_tool_use_id": "task-1", "message": {"id": "m2", "model": "claude-haiku-5-5", "content": [], "usage": usage(5, 0, 90000)}}));
        fold.apply(&mut items, &json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "m3", "model": "<synthetic>", "content": [], "usage": usage(0, 0, 0)}}));
        assert_eq!(fold.news.context_used, Some(30002), "a subagent's call and a synthetic record leave it alone");
        fold.apply(
            &mut items,
            &json!({"type": "result", "subtype": "success", "modelUsage": {
                "claude-haiku-5-5": {"contextWindow": 200000},
                "claude-opus-5-5[1m]": {"contextWindow": 1000000}
            }}),
        );
        assert_eq!(fold.news.context_window, None, "no entry names the main model and there are two");
        fold.apply(&mut items, &json!({"type": "result", "subtype": "success", "modelUsage": {"claude-haiku-5-5": {"contextWindow": 200000}, "claude-opus-5-5": {"contextWindow": 1000000}}}));
        assert_eq!(fold.news.context_window, Some(1000000));
        fold.apply(&mut items, &json!({"type": "conversation_reset", "uuid": "c"}));
        assert!(fold.news.context_cleared);
        assert_eq!(fold.news.conversation_left, Some(Left::ByCommand), "an older claude does not say why");
    }

    /// The other triggers are from the record's description in claude 2.1.357. Only `clear` was captured.
    #[test]
    fn a_reset_says_whether_a_command_made_it() {
        for (trigger, left) in [("clear", Left::ByCommand), ("plan_mode_exit", Left::ByItself), ("fresh_session", Left::ByItself), ("onboarding", Left::ByItself)] {
            let mut fold = Fold::default();
            fold.apply(&mut Transcript::default(), &json!({"type": "conversation_reset", "uuid": "c", "trigger": trigger}));
            assert_eq!(fold.news.conversation_left, Some(left), "{trigger}");
        }
    }

    #[test]
    fn a_result_and_a_reset_name_the_persons_messages_by_their_item_ids() {
        let id = |uuid: &str| format!("{MESSAGE_ID}{uuid}");
        let mut fold = Fold::default();
        let mut sent = FoldApi::send(&mut fold, "/new", &Attachments::default()).remove(0);
        fold.name_message(&mut sent, &id("a-1"));
        assert_eq!(sent["uuid"], "a-1");

        let mut news = |record: Value| {
            fold.apply(&mut Transcript::default(), &record);
            FoldApi::take_news(&mut fold)
        };
        let folded = news(json!({"type": "result", "subtype": "success", "user_message_uuid": "a-1", "user_message_uuids": ["a-1", "a-2"]})).answered;
        assert!(folded.contains(&id("a-1")) && folded.contains(&id("a-2")), "{folded:?}");
        assert_eq!(news(json!({"type": "result", "subtype": "success", "user_message_uuid": "a-3"})).answered, [id("a-3")]);
        assert!(news(json!({"type": "result", "subtype": "success"})).answered.is_empty(), "nothing named, nothing answered");
        assert_eq!(news(json!({"type": "conversation_reset", "uuid": "c", "trigger": "clear", "user_message_uuid": "a-4"})).left_on, Some(id("a-4")));
    }

    #[test]
    fn a_changed_command_list_replaces_the_one_from_the_start() {
        let mut fold = Fold::default();
        fold.apply(&mut Transcript::default(), &json!({"type": "system", "subtype": "commands_changed", "commands": [{"name": "deploy", "description": "Ship it"}]}));
        let commands = fold.news.commands.take().expect("the new list");
        assert_eq!(commands.iter().map(|c| c.insert.as_str()).collect::<Vec<_>>(), ["/deploy"]);
    }

    /// Captured from claude 2.1.357: `/clear` as the first message of a process.
    #[test]
    fn a_clear_before_any_turn_still_moves_the_id() {
        let mut fold = Fold::default();
        let mut items = Transcript::default();
        fold.apply(&mut items, &json!({"type": "conversation_reset", "new_conversation_id": "c-ghost", "uuid": "c-ghost", "trigger": "clear", "session_id": "c1"}));
        assert_eq!(fold.news.conversation.take(), None);
        fold.apply(&mut items, &json!({"type": "system", "subtype": "init", "session_id": "c2"}));
        assert_eq!(fold.news.conversation.take().as_deref(), Some("c2"));
    }

    #[test]
    fn only_a_command_that_clears_leaves_the_conversation() {
        for text in ["/clear", " /clear\n", "/reset", "/new", "/clear the plan"] {
            assert!(Adapter.leaves_conversation(text, &[]), "{text:?}");
        }
        for text in ["", "clear", "/compact", "/clearing", "run /clear", "\u{200B}/clear"] {
            assert!(!Adapter.leaves_conversation(text, &[]), "{text:?}");
        }
    }

    /// The entries are as claude 2.1.357 lists them.
    #[test]
    fn a_persons_own_command_of_that_name_does_not_leave_the_conversation() {
        let built_in = json!({"name": "clear", "aliases": ["reset", "new"], "builtin": true});
        let own = json!({"name": "new", "source": "user"});
        let list = |entries: &[&Value]| commands_of(&json!({ "commands": entries }));
        let hidden = list(&[&own, &built_in]);
        assert!(!Adapter.leaves_conversation("/new notes", &hidden));
        assert!(Adapter.leaves_conversation("/clear", &hidden) && Adapter.leaves_conversation("/reset", &hidden), "the other names are still claude's");
        assert!(Adapter.leaves_conversation("/new", &list(&[&built_in])));
        assert!(Adapter.leaves_conversation("/new", &list(&[&own])), "no entry is marked as built in, so the list does not tell");
    }

    #[test]
    fn lines_resume_or_name_the_conversation() {
        assert_eq!(line("claude --x", "id1", true), format!("claude --x --resume id1 {STRUCTURED_FLAGS}"));
        assert!(line("claude", "id1", false).starts_with("claude --session-id id1 -p "));
        assert_eq!(Adapter.terminal_line("claude --x", "id1"), "claude --x --resume id1");
    }

    #[test]
    fn a_profiles_own_conversation_flags_never_reach_ktrlrs() {
        let drop = |line: &str| driver().without_selectors(line);
        assert_eq!(drop("claude --continue --x"), "claude --x");
        assert_eq!(drop("claude -c"), "claude");
        assert_eq!(drop("claude --resume abc --x"), "claude --x");
        assert_eq!(drop("claude --resume=abc --x"), "claude --x");
        assert_eq!(drop("claude -r abc"), "claude");
        assert_eq!(drop("claude -r --x"), "claude --x");
        assert_eq!(drop("claude --session-id abc --x"), "claude --x");
        assert_eq!(drop("claude --session-id=abc --x"), "claude --x");
        assert_eq!(drop("claude --name -c --x"), "claude --name -c --x", "an option's value is not a flag");
        assert_eq!(drop("claude --append-system-prompt 'be -c brief' --model '-r'"), "claude --append-system-prompt 'be -c brief' --model '-r'");
        assert_eq!(drop("claude --x -- -c"), "claude --x -- -c");
        assert_eq!(line("claude --continue --x", "id1", false), format!("claude --x --session-id id1 {STRUCTURED_FLAGS}"));
        assert_eq!(Adapter.terminal_line("claude -c", "id1"), "claude --resume id1");
    }

    #[test]
    fn the_newest_conversation_leaves_out_the_ones_held_elsewhere() {
        let config = tempfile::tempdir().unwrap();
        let folder = config.path().join("projects/-work");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("c1.jsonl"), "").unwrap();
        std::fs::File::options().write(true).open(folder.join("c1.jsonl")).unwrap().set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(30)).unwrap();
        std::fs::write(folder.join("c2.jsonl"), "{\"type\":\"assistant\",\"permissionMode\":\"plan\"}\n").unwrap();
        let store = Store(config.path().to_owned());
        let epoch = std::time::UNIX_EPOCH;
        assert_eq!(store.newest("/work", epoch, &[]).as_deref(), Some("c2"));
        assert_eq!(store.newest("/work", epoch, &["c2".to_owned()]).as_deref(), Some("c1"));
        assert_eq!(store.newest("/work", epoch, &["c1".to_owned(), "c2".to_owned()]), None);
        assert!(store.has(Some("/work"), "c1") && !store.has(Some("/work"), "c3"));
        assert!(store.has(None, "c2") && !store.has(None, "c3"));
        assert!(Store(config.path().join("missing")).has(None, "c3"), "claude's folders cannot be listed, so it cannot tell");
        assert_eq!(store.history("/work", "c2").mode.as_deref(), Some("plan"));
        assert_eq!(store.history("/work", "c3"), HistoryMeta::default());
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
        assert_eq!(newest_conversation(config.path(), "/work/my.repo", epoch, &[]).as_deref(), Some("c1"));
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        assert_eq!(newest_conversation(config.path(), "/work/my.repo", later, &[]), None, "a conversation from before the session is not its own");
    }
}
