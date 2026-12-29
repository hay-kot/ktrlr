//! A session's conversation as the phone shows it: the items of `conversation.show` turned into turns with markdown text, one-line
//! tool calls with a collapsed body, and inline diffs cut at [`DIFF_LINES`]. Pure: the [`Conversation`](crate::conversation::Conversation)
//! object reads and follows the daemon and calls these.
//!
//! The daemon's items carry no diff. An edit tool call's diff comes from its input, as the desktop's conversation view builds it:
//! claude's `Edit` and `MultiEdit` and pi's `edit` carry old and new text, codex's file change carries a unified diff per file.

use crate::needs_you::{self, ConversationRequest, NeedsYouOption, NeedsYouSource};
use crate::transcript::{self, ChatRow};
use serde_json::Value;

/// A diff shows this many lines; the rest is counted ("N more lines").
pub const DIFF_LINES: usize = 40;
/// A tool's collapsed body shows this many lines of its input or output.
pub const BODY_LINES: usize = 40;
/// Turns shown at first, and each time "earlier" is asked for.
pub const PAGE_TURNS: usize = 60;
/// Unchanged lines kept around the changed ones of an old and new text pair.
const CONTEXT_LINES: usize = 2;
/// What the row of a command the person ran themselves calls it.
pub(crate) const PERSON_SHELL: &str = "! Shell";

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum ChatRole {
    User,
    Assistant,
    /// The agent's visible reasoning.
    Thinking,
    Tool,
    /// What the runtime or the agent's harness says: a failure, an interrupt, a finished background task.
    Notice,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum ToolState {
    Running,
    Done,
    Failed,
    /// Waits for the person's answer.
    Asking,
    Denied,
    /// The agent's process ended before the call did.
    Lost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum DiffKind {
    Context,
    Added,
    Removed,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct DiffLine {
    pub kind: DiffKind,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct DiffHunk {
    /// The `@@ -1,3 +1,4 @@` line of a unified diff; empty for a change built from old and new text.
    pub header: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ChatDiff {
    pub path: String,
    pub added: u32,
    pub removed: u32,
    pub hunks: Vec<DiffHunk>,
    /// Lines past the cut, counted and not shown.
    pub hidden_lines: u32,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ChatTool {
    /// What the row calls the tool: `Shell`, `Read`, `Edit`, `server: tool` for an MCP tool.
    pub name: String,
    /// The daemon's tool kind (`shell`, `edit`, ...), or the phone's guess from the name; empty for a tool that is neither.
    pub kind: String,
    /// The one line the collapsed row shows: the command, path or pattern.
    pub summary: String,
    /// The summary is the command itself, which reads as code, and not words about it.
    pub summary_is_code: bool,
    /// Dim words after it: `+3 -1` for an edit, a line range for a read.
    pub badge: String,
    pub state: ToolState,
    /// What the call was given, when the summary cuts it: a shell command of several lines.
    pub input: String,
    /// What it answered, cut at [`BODY_LINES`].
    pub output: String,
    pub hidden_output_lines: u32,
    pub diffs: Vec<ChatDiff>,
    /// The plan an agent asks to leave plan mode with, in Markdown; empty for every other call.
    pub plan: String,
    /// The call ended and the shell it started still runs.
    pub in_background: bool,
    /// How many subagents the call started; 0 for every other call.
    pub subagents: u32,
    /// How many of them have not ended, the ones that wait to start too.
    pub open_subagents: u32,
}

/// Why the agent never got a message. The daemon keeps its words and files, so [`Conversation::send_again`](crate::conversation::Conversation::send_again)
/// needs only the turn's id.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct NotSent {
    pub reason: String,
    /// What became of the agent, and what a new send does.
    pub hint: Option<String>,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ChatTurn {
    /// The daemon's item id: stable, and what an update replaces.
    pub id: String,
    pub role: ChatRole,
    /// Markdown for the person and the agent; plain words for a notice. Empty for a tool.
    pub text: String,
    /// The text still grows, or the tool's input is still being written.
    pub streaming: bool,
    pub tool: Option<ChatTool>,
    /// Set on the person's message while it waits for them to send it again or dismiss it.
    pub not_sent: Option<NotSent>,
    pub at_ms: Option<i64>,
    pub ended_ms: Option<i64>,
    /// The id of the call that made this one: it shows under that call.
    pub nested_in: Option<String>,
    /// Who sent the person's message, while the conversation is shared or has a guest's message; None otherwise.
    pub sender: Option<crate::senders::ChatSender>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum ChatStatus {
    Idle,
    Working,
    /// A tool waits for an answer.
    Blocked,
    /// No agent process: the next message starts one.
    Stopped,
    Starting,
}

/// The question or permission request docked above the composer.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ChatAsk {
    pub request: String,
    pub source: NeedsYouSource,
    pub question: String,
    /// One tap each. An option with no `answer` is one the phone cannot send (several questions, a multi-pick).
    pub options: Vec<NeedsYouOption>,
}

/// A model the agent offers.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ChatModel {
    /// What `conversation.model` takes.
    pub value: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ChatEffort {
    pub value: String,
    pub label: String,
}

/// A permission mode as a client shows it.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ChatMode {
    /// What `conversation.mode` takes.
    pub value: String,
    pub label: String,
    /// One line on what the mode lets the agent do; empty when there is none.
    pub hint: String,
    pub risky: bool,
}

/// Everything the chat screen draws, pushed whole after each change.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ChatView {
    /// The newest turns, oldest first, with neighbouring tool calls folded into runs.
    pub rows: Vec<ChatRow>,
    /// Turns before the first one shown.
    pub earlier: u32,
    /// The session's agent view is the conversation. False in the terminal view: there is nothing to show and no message to send.
    pub in_chat_view: bool,
    /// Empty when the session's agent has no structured mode.
    pub agent: String,
    pub model: Option<String>,
    /// The model chip's words ("Opus 5.5 \u{b7} High"): the listed name of the current model and the effort when known. Empty when the
    /// agent lists no models, which is when the chip is hidden.
    pub model_label: String,
    /// The `value` of the listed model that is current, so the menu can check it.
    pub model_value: Option<String>,
    /// The models `conversation.model` takes, as the running agent listed them; empty until it has.
    pub models: Vec<ChatModel>,
    /// The effort levels of the current model; empty when it has none.
    pub efforts: Vec<ChatEffort>,
    /// The current effort level's `value`.
    pub effort: Option<String>,
    /// The mode chip's words; empty when the agent has no modes, which is when the chip is hidden.
    pub mode_label: String,
    /// True when the current mode lets the agent act with little or no check, so the chip draws in the warning tone.
    pub mode_risky: bool,
    /// The current mode's `value`.
    pub mode: Option<String>,
    /// The modes `conversation.mode` takes, in the daemon's order.
    pub modes: Vec<ChatMode>,
    pub status: ChatStatus,
    /// What the agent does right now, for the live line; None between turns.
    pub activity: Option<String>,
    pub turn_started_ms: Option<i64>,
    /// Why the last start or turn failed.
    pub error: Option<String>,
    pub ask: Option<ChatAsk>,
    /// The agent's commands and skills, as its running process listed them; empty until it has.
    pub commands: Vec<crate::commands::ChatCommand>,
}

impl ChatView {
    pub fn turns(&self) -> Vec<&ChatTurn> {
        self.rows.iter().flat_map(ChatRow::turns).collect()
    }
}

fn not_sent_of(item: &Value) -> Option<NotSent> {
    let words = |key: &str| item["not_sent"][key].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    item["not_sent"].is_object().then(|| NotSent { reason: words("reason").unwrap_or_default(), hint: words("hint") })
}

/// One item as a turn. None for what the main transcript leaves out: a subagent's own records (they belong under its call) and an
/// entry with nothing to say.
pub fn turn_of(item: &Value) -> Option<ChatTurn> {
    if item["parent"].is_string() {
        return None;
    }
    let id = item["id"].as_str()?.to_owned();
    let text = item["text"].as_str().unwrap_or_default();
    let streaming = item["streaming"] == true;
    let (at_ms, ended_ms) = times_of(item);
    let turn = |role, text: &str, tool| ChatTurn {
        id: id.clone(),
        role,
        text: text.to_owned(),
        streaming,
        tool,
        not_sent: not_sent_of(item),
        at_ms,
        ended_ms,
        nested_in: item["tool"]["nested_in"].as_str().map(str::to_owned),
        sender: None,
    };
    match item["kind"].as_str()? {
        "user" => Some(turn(ChatRole::User, text.trim(), None)),
        // The live line says that an answer with no words yet is on its way.
        "assistant" => (!text.trim().is_empty()).then(|| turn(ChatRole::Assistant, text, None)),
        "thinking" => (!text.trim().is_empty()).then(|| turn(ChatRole::Thinking, text.trim(), None)),
        "notice" => (!text.trim().is_empty()).then(|| turn(ChatRole::Notice, text.trim(), None)),
        "event" => {
            let words = item["event"]["summary"].as_str().filter(|s| !s.trim().is_empty()).unwrap_or(text);
            let words = if words.trim().is_empty() && item["event"]["kind"] == "interrupted" { "Interrupted" } else { words.trim() };
            (!words.is_empty()).then(|| turn(ChatRole::Notice, first_line(words), None))
        }
        "tool" => Some(turn(ChatRole::Tool, "", Some(tool_of(&item["tool"])))),
        _ => None,
    }
}

/// When `item` started and ended. The daemon makes a row for a run that no call started, and that row starts and ends at once: its
/// subagents have the time, once they have all ended.
fn times_of(item: &Value) -> (Option<i64>, Option<i64>) {
    let own = (item["started_at"].as_i64(), item["ended_at"].as_i64());
    let subagents = item["tool"]["subagents"].as_array().map_or(&[][..], Vec::as_slice);
    if subagents.is_empty() || own.0.is_none() || own.0 != own.1 {
        return own;
    }
    if subagents.iter().any(|s| matches!(s["status"].as_str(), Some("queued" | "running"))) {
        return (None, None);
    }
    (subagents.iter().filter_map(|s| s["started_at"].as_i64()).min(), subagents.iter().filter_map(|s| s["ended_at"].as_i64()).max())
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Shell,
    Read,
    Write,
    Edit,
    Grep,
    Glob,
    Web,
    Todo,
    Agent,
    Skill,
    Other,
}

impl Kind {
    fn word(self) -> &'static str {
        match self {
            Kind::Shell => "shell",
            Kind::Read => "read",
            Kind::Write => "write",
            Kind::Edit => "edit",
            Kind::Grep => "grep",
            Kind::Glob => "glob",
            Kind::Web => "web",
            Kind::Todo => "todo",
            Kind::Agent => "agent",
            Kind::Skill => "skill",
            Kind::Other => "",
        }
    }
}

/// The daemon's `tool.kind`, else a guess from the name: agents name the same tool differently (claude `Bash`, codex
/// `commandExecution`, pi `bash`).
fn kind_of(tool: &Value) -> Kind {
    let by_word = |word: &str| {
        Some(match word {
            "shell" => Kind::Shell,
            "read" => Kind::Read,
            "write" => Kind::Write,
            "edit" => Kind::Edit,
            "grep" => Kind::Grep,
            "glob" => Kind::Glob,
            "web" => Kind::Web,
            "todo" => Kind::Todo,
            "agent" => Kind::Agent,
            "skill" => Kind::Skill,
            _ => return None,
        })
    };
    tool["kind"].as_str().and_then(by_word).unwrap_or_else(|| match tool["name"].as_str().unwrap_or_default().to_ascii_lowercase().as_str() {
        "bash" | "shell" | "!" | "commandexecution" | "exec_command" | "local_shell" => Kind::Shell,
        "read" | "read_file" => Kind::Read,
        "write" => Kind::Write,
        "edit" | "multiedit" => Kind::Edit,
        "grep" => Kind::Grep,
        "glob" | "find" | "ls" => Kind::Glob,
        "webfetch" | "websearch" => Kind::Web,
        "todowrite" => Kind::Todo,
        "task" | "agent" => Kind::Agent,
        "skill" => Kind::Skill,
        _ => Kind::Other,
    })
}

/// An MCP tool by its server and its own name: claude calls them `mcp__<server>__<tool>`.
fn tool_words(name: &str) -> String {
    match name.strip_prefix("mcp__").and_then(|n| n.split_once("__")) {
        Some((server, tool)) if !server.is_empty() && !tool.is_empty() => format!("{server}: {tool}"),
        _ => name.to_owned(),
    }
}

fn first_line(text: &str) -> &str {
    text.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().trim()
}

fn state_of(tool: &Value) -> ToolState {
    match tool["status"].as_str().unwrap_or_default() {
        "done" => ToolState::Done,
        "failed" => ToolState::Failed,
        "asking" => ToolState::Asking,
        "denied" => ToolState::Denied,
        "lost" => ToolState::Lost,
        _ => ToolState::Running,
    }
}

/// The first `limit` lines of `text` and how many it has beyond them.
fn clip(text: &str, limit: usize) -> (String, u32) {
    let lines: Vec<&str> = text.lines().collect();
    let shown = lines.len().min(limit);
    (lines[..shown].join("\n"), (lines.len() - shown) as u32)
}

pub fn tool_of(tool: &Value) -> ChatTool {
    let kind = kind_of(tool);
    let raw_name = tool["name"].as_str().unwrap_or_default();
    let input = &tool["input"];
    let s = |key: &str| input[key].as_str().unwrap_or_default();
    let path = [s("file_path"), s("path")].into_iter().find(|p| !p.is_empty()).unwrap_or_default();
    let state = state_of(tool);
    let plan = if raw_name == "ExitPlanMode" { s("plan").trim() } else { "" };
    let summary_is_code = kind == Kind::Shell && s("description").trim().is_empty();
    let diffs = if matches!(kind, Kind::Edit | Kind::Write) { edit_diffs(kind == Kind::Write, input) } else { Vec::new() };

    let children = tool["subagents"].as_array().filter(|_| kind == Kind::Agent).map_or(&[][..], Vec::as_slice);
    let words = |child: &Value, key: &str| first_line(child[key].as_str().unwrap_or_default()).to_owned();
    let failed: Vec<&Value> = children.iter().filter(|c| c["status"] == "failed").collect();

    let open_subagents = match children {
        [] => usize::from(kind == Kind::Agent && matches!(state, ToolState::Running | ToolState::Asking)),
        _ => children.iter().filter(|c| matches!(c["status"].as_str(), Some("queued" | "running"))).count(),
    };
    // A call that stands alone has no run line to say it.
    let left_open = open_subagents > 0 && !matches!(state, ToolState::Running | ToolState::Asking);

    let (name, summary, badge, body_input) = match kind {
        Kind::Shell => {
            let (command, description) = (s("command"), s("description").trim());
            let summary = short_home(if description.is_empty() { first_line(command) } else { description });
            let name = if raw_name == "!" { PERSON_SHELL } else { "Shell" };
            let full = if command.lines().count() > 1 || command != summary { command.trim().to_owned() } else { String::new() };
            (name.to_owned(), summary, String::new(), full)
        }
        Kind::Read => {
            let range = match (input["offset"].as_u64(), input["limit"].as_u64()) {
                (Some(o), Some(l)) => format!("L{o}-{}", o + l),
                (Some(o), None) => format!("L{o}"),
                (None, Some(l)) => format!("L1-{l}"),
                (None, None) => String::new(),
            };
            ("Read".to_owned(), short_home(path), range, String::new())
        }
        Kind::Write => ("Write".to_owned(), short_home(path), String::new(), String::new()),
        Kind::Edit => {
            let (added, removed) = diffs.iter().fold((0, 0), |(a, r), d| (a + d.added, r + d.removed));
            let summary = if path.is_empty() { diffs.first().map(|d| d.path.clone()).unwrap_or_default() } else { path.to_owned() };
            ("Edit".to_owned(), short_home(&summary), format!("+{added} -{removed}"), String::new())
        }
        Kind::Grep => ("Grep".to_owned(), format!("{} in {}", s("pattern"), short_home(Some(s("path")).filter(|p| !p.is_empty()).unwrap_or("."))), String::new(), String::new()),
        Kind::Glob if raw_name.eq_ignore_ascii_case("ls") => ("List".to_owned(), short_home(Some(s("path")).filter(|p| !p.is_empty()).unwrap_or(".")), String::new(), String::new()),
        Kind::Glob => ("Glob".to_owned(), s("pattern").to_owned(), String::new(), String::new()),
        Kind::Web => {
            (if raw_name.is_empty() { "Web" } else { raw_name }.to_owned(), [s("url"), s("query")].into_iter().find(|v| !v.is_empty()).unwrap_or_default().to_owned(), String::new(), String::new())
        }
        Kind::Todo => {
            let steps = tool["todos"].as_array().map_or(0, Vec::len);
            let done = tool["todos"].as_array().into_iter().flatten().filter(|t| t["status"] == "completed").count();
            ("Todos".to_owned(), if steps == 0 { String::new() } else { format!("{done} of {steps} done") }, String::new(), String::new())
        }
        Kind::Agent => match children {
            [] => ("Subagent".to_owned(), first_line(s("description")).to_owned(), s("subagent_type").to_owned(), String::new()),
            [child] if left_open => ("Subagent".to_owned(), words(child, "title"), "in the background".to_owned(), String::new()),
            [child] => ("Subagent".to_owned(), words(child, "title"), if failed.is_empty() { words(child, "kind") } else { "failed".to_owned() }, String::new()),
            _ => {
                let names: Vec<String> = children.iter().map(|c| words(c, "title")).collect();
                let failed = (!failed.is_empty()).then(|| format!("{} failed", failed.len()));
                let left = left_open.then(|| format!("{open_subagents} in the background"));
                (format!("{} subagents", children.len()), names.join(", "), failed.into_iter().chain(left).collect::<Vec<_>>().join(" \u{b7} "), String::new())
            }
        },
        Kind::Skill => ("Skill".to_owned(), s("skill").to_owned(), String::new(), String::new()),
        Kind::Other if !plan.is_empty() => ("Plan".to_owned(), String::new(), String::new(), String::new()),
        Kind::Other => (tool_words(raw_name), summary_of(input), String::new(), String::new()),
    };

    let body = match kind {
        Kind::Todo => tool["todos"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| {
                format!(
                    "{} {}",
                    match t["status"].as_str() {
                        Some("completed") => "[x]",
                        Some("in_progress") => "[~]",
                        _ => "[ ]",
                    },
                    t["text"].as_str().unwrap_or_default()
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
        // The diff is the result of an edit that went through; only a call that did not goes on to say why.
        Kind::Edit | Kind::Write if state == ToolState::Done => String::new(),
        // The phone has no list of subagents, so the call itself says why one failed.
        Kind::Agent if !failed.is_empty() => {
            let why = failed.iter().filter(|c| c["error"].is_string()).map(|c| format!("{}: {}", words(c, "title"), words(c, "error")));
            why.chain([tool["output"].as_str().unwrap_or_default().trim_end().to_owned()]).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
        }
        _ => tool["output"].as_str().unwrap_or_default().trim_end().to_owned(),
    };
    let (output, hidden_output_lines) = clip(&body, BODY_LINES);
    let (input_text, _) = clip(&body_input, BODY_LINES);
    ChatTool {
        name,
        kind: kind.word().to_owned(),
        summary,
        summary_is_code,
        badge,
        state,
        input: input_text,
        output,
        hidden_output_lines,
        diffs,
        plan: plan.to_owned(),
        in_background: tool["background"]["status"] == "running",
        subagents: if kind == Kind::Agent { children.len().max(1) as u32 } else { 0 },
        open_subagents: open_subagents as u32,
    }
}

/// What a tool row says after the tool's name: the command, path or pattern it was given.
fn summary_of(input: &Value) -> String {
    for key in ["command", "file_path", "path", "pattern", "url", "query", "description", "prompt"] {
        if let Some(value) = input[key].as_str().filter(|v| !v.trim().is_empty()) {
            return short_home(first_line(value));
        }
    }
    String::new()
}

/// `text` with each path under a home folder written from `~`. A phone row is one short line, and `/Users/<login>/` at the front
/// of a path costs it the part that says what ran. The row's opened body keeps the command as it was given.
fn short_home(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut path_may_start = true;
    while let Some(c) = rest.chars().next() {
        if let Some(after) = Some(rest).filter(|_| path_may_start).and_then(under_home) {
            out.push('~');
            rest = after;
            path_may_start = false;
            continue;
        }
        path_may_start = !(c.is_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '~'));
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
    out
}

/// What follows `/Users/<login>` or `/home/<login>` at the start of `text`.
fn under_home(text: &str) -> Option<&str> {
    let rest = text.strip_prefix("/Users/").or_else(|| text.strip_prefix("/home/"))?;
    let login = rest.find(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '_' | '-'))).unwrap_or(rest.len());
    (login > 0).then(|| &rest[login..])
}

/// A diff line of one kind, before the cut.
type Row = (DiffKind, String);

/// Each file an edit tool call changes, with its diff cut at [`DIFF_LINES`].
fn edit_diffs(write: bool, input: &Value) -> Vec<ChatDiff> {
    let path_of = |v: &Value| v["file_path"].as_str().or_else(|| v["path"].as_str()).unwrap_or_default().to_owned();
    if let Some(files) = input["files"].as_array() {
        return files
            .iter()
            .map(|file| {
                let diff = file["diff"].as_str().unwrap_or_default();
                let hunks = match file["kind"].as_str() {
                    Some("add") => vec![DiffHunk { header: String::new(), lines: all_lines(DiffKind::Added, diff) }],
                    Some("delete") => vec![DiffHunk { header: String::new(), lines: all_lines(DiffKind::Removed, diff) }],
                    _ => from_unified(diff),
                };
                cut(path_of(file), hunks)
            })
            .collect();
    }
    if write {
        return match input["content"].as_str() {
            Some(content) => vec![cut(path_of(input), vec![DiffHunk { header: String::new(), lines: all_lines(DiffKind::Added, content) }])],
            None => Vec::new(),
        };
    }
    let side = |v: &Value, keys: [&str; 2]| keys.iter().find_map(|k| v[*k].as_str()).map(str::to_owned);
    let pair = |v: &Value| Some((side(v, ["old_string", "oldText"]).unwrap_or_default(), side(v, ["new_string", "newText"])?));
    let pairs: Vec<(String, String)> = match input["edits"].as_array() {
        Some(edits) => edits.iter().filter_map(pair).collect(),
        None => pair(input).into_iter().collect(),
    };
    if pairs.is_empty() {
        return Vec::new();
    }
    let hunks = pairs.iter().map(|(old, new)| DiffHunk { header: String::new(), lines: from_edit(old, new) }).collect();
    vec![cut(path_of(input), hunks)]
}

fn all_lines(kind: DiffKind, text: &str) -> Vec<DiffLine> {
    text.lines().map(|l| DiffLine { kind, text: l.to_owned() }).collect()
}

/// The changed lines between two texts: what they share at the start and the end is context (a little of it), the middle is
/// removed and then added. A line-by-line diff would read better for edits with several changes in a block; an edit tool call
/// is nearly always one replaced block.
fn from_edit(old: &str, new: &str) -> Vec<DiffLine> {
    let (old, new): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..].iter().rev().zip(new[prefix..].iter().rev()).take_while(|(a, b)| a == b).count();
    let line = |kind, text: &str| DiffLine { kind, text: text.to_owned() };
    let mut lines: Vec<DiffLine> = old[prefix.saturating_sub(CONTEXT_LINES)..prefix].iter().map(|l| line(DiffKind::Context, l)).collect();
    lines.extend(old[prefix..old.len() - suffix].iter().map(|l| line(DiffKind::Removed, l)));
    lines.extend(new[prefix..new.len() - suffix].iter().map(|l| line(DiffKind::Added, l)));
    lines.extend(old[old.len() - suffix..].iter().take(CONTEXT_LINES).map(|l| line(DiffKind::Context, l)));
    lines
}

/// A unified diff's hunks. The file headers before the first `@@` are dropped; a diff with no `@@` is one hunk.
fn from_unified(diff: &str) -> Vec<DiffHunk> {
    let mut hunks: Vec<DiffHunk> = Vec::new();
    for line in diff.lines() {
        if line.starts_with("@@") {
            hunks.push(DiffHunk { header: line.to_owned(), lines: Vec::new() });
            continue;
        }
        if hunks.is_empty() && (line.starts_with("---") || line.starts_with("+++") || line.starts_with("diff ") || line.starts_with("index ")) {
            continue;
        }
        let row: Row = match line.chars().next() {
            Some('+') => (DiffKind::Added, line[1..].to_owned()),
            Some('-') => (DiffKind::Removed, line[1..].to_owned()),
            Some('\\') => continue,
            Some(' ') => (DiffKind::Context, line[1..].to_owned()),
            _ => (DiffKind::Context, line.to_owned()),
        };
        if hunks.is_empty() {
            hunks.push(DiffHunk { header: String::new(), lines: Vec::new() });
        }
        hunks.last_mut().expect("a hunk was just pushed").lines.push(DiffLine { kind: row.0, text: row.1 });
    }
    hunks
}

/// Counts the changed lines, then keeps the first [`DIFF_LINES`] lines over the hunks.
fn cut(path: String, hunks: Vec<DiffHunk>) -> ChatDiff {
    let lines = hunks.iter().flat_map(|h| &h.lines);
    let added = lines.clone().filter(|l| l.kind == DiffKind::Added).count() as u32;
    let removed = lines.filter(|l| l.kind == DiffKind::Removed).count() as u32;
    let mut room = DIFF_LINES;
    let mut hidden = 0usize;
    let mut kept = Vec::new();
    for mut hunk in hunks {
        let take = hunk.lines.len().min(room);
        hidden += hunk.lines.len() - take;
        hunk.lines.truncate(take);
        room -= take;
        if take > 0 || hidden == 0 {
            kept.push(hunk);
        }
    }
    ChatDiff { path, added, removed, hunks: kept, hidden_lines: hidden as u32 }
}

fn status_of(word: &str) -> ChatStatus {
    match word {
        "working" => ChatStatus::Working,
        "blocked" => ChatStatus::Blocked,
        "stopped" => ChatStatus::Stopped,
        "starting" => ChatStatus::Starting,
        _ => ChatStatus::Idle,
    }
}

/// The docked ask of the oldest request that waits: its question and one tap per option.
fn ask_of(session: &str, agent: &str, requests: &[ConversationRequest]) -> Option<ChatAsk> {
    let request = requests.first()?;
    let (source, question, options) = needs_you::request_options(session, agent, request);
    Some(ChatAsk { request: request.request.clone(), source, question, options })
}

fn strings(list: &Value) -> impl Iterator<Item = &str> {
    list.as_array().into_iter().flatten().filter_map(Value::as_str)
}

fn model_choices(meta: &Value) -> &[Value] {
    meta["models"].as_array().map_or(&[], Vec::as_slice)
}

/// The listed model that the view's `model` is: by its value, or by the id it runs as (claude's alias `opus` runs as `claude-opus-4-8`).
fn current_choice(meta: &Value) -> Option<&Value> {
    let name = meta["model"].as_str()?;
    model_choices(meta).iter().find(|m| m["value"] == name || m["resolved"] == name)
}

/// "High", "Extra high": an effort level as the chip and menu say it, as the desktop does.
fn effort_label(level: &str) -> String {
    let words = if level == "xhigh" { "extra high" } else { level };
    let mut chars = words.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// A listed model's name in the menu: its label, or for an alias whose label does not name its model ("Default (recommended)") the label's first
/// words with the model the agent says it runs: "Default (Opus 5.5)".
fn choice_label(choice: &Value) -> Option<String> {
    let label = choice["label"].as_str()?;
    Some(match choice["runs"].as_str() {
        Some(runs) => format!("{} ({runs})", label.split_once(" (").map_or(label, |(head, _)| head)),
        None => label.to_owned(),
    })
}

/// The model chip's words, short enough for a phone: the model's name ("Opus 5.5"; an alias like claude's "default" says the model it
/// runs) and the effort only when one is set and it is not "default". Empty with no listed models: the agent cannot change its
/// model, so the phone shows no chip.
fn model_label(meta: &Value) -> String {
    if model_choices(meta).is_empty() {
        return String::new();
    }
    let choice = current_choice(meta);
    let name = match (choice, meta["model"].as_str()) {
        (Some(c), _) => c["runs"].as_str().or_else(|| c["label"].as_str()).unwrap_or("Model").to_owned(),
        (None, Some(model)) => model.to_owned(),
        (None, None) => "Model".to_owned(),
    };
    match meta["effort"].as_str().filter(|e| !e.is_empty() && *e != "default") {
        Some(effort) => format!("{name} \u{b7} {}", effort_label(effort)),
        None => name,
    }
}

fn mode_label(meta: &Value) -> String {
    if meta["modes"].as_array().is_none_or(Vec::is_empty) {
        return String::new();
    }
    meta["mode"].as_str().map_or_else(|| "Default".to_owned(), |m| short_mode(m, &mode_info(meta, m).label))
}

/// The mode chip's one short word. The daemon sends no short form, so the known modes use this table next to the desktop's labels, and
/// an unknown mode keeps the daemon's label. The menu keeps the full labels.
fn short_mode(mode: &str, label: &str) -> String {
    match mode {
        "default" => "Default",
        "acceptEdits" => "Accept edits",
        "plan" => "Plan",
        "auto" => "Auto",
        "dontAsk" => "Don't ask",
        "bypassPermissions" => "Bypass",
        "read-only" => "Read only",
        "full-access" => "Full access",
        _ => label,
    }
    .to_owned()
}

/// How the view's agent shows `mode`: the daemon's `mode_info` entry, else the table the desktop keeps for a daemon older than the field.
fn mode_info(meta: &Value, mode: &str) -> ChatMode {
    if let Some(i) = meta["mode_info"].as_array().into_iter().flatten().find(|i| i["value"] == mode) {
        return ChatMode {
            value: mode.to_owned(),
            label: i["label"].as_str().unwrap_or(mode).to_owned(),
            hint: i["hint"].as_str().unwrap_or_default().to_owned(),
            risky: i["risky"].as_bool().unwrap_or_default(),
        };
    }
    let agent = meta["agent"].as_str().unwrap_or_default();
    let (label, hint, risky) = match (agent, mode) {
        (_, "default") => ("Default", "asks before edits and commands", false),
        (_, "acceptEdits") => ("Accept edits", "edits files without asking", false),
        (_, "plan") => ("Plan", "reads and plans, changes nothing", false),
        ("codex", "auto") => ("Auto", "edits the workspace, asks for more", false),
        (_, "auto") => ("Auto", "decides when to ask", false),
        (_, "dontAsk") => ("Don't ask", "denies what it would ask about", false),
        (_, "bypassPermissions") => ("Bypass permissions", "never asks", true),
        (_, "read-only") => ("Read only", "asks before any change", false),
        (_, "full-access") => ("Full access", "no sandbox, never asks", true),
        _ => (mode, "", false),
    };
    ChatMode { value: mode.to_owned(), label: label.to_owned(), hint: hint.to_owned(), risky }
}

/// The screen's state: the `conversation.show` answer without its items (`meta`), the turns of every item, and the window of them
/// to show (the last `window`).
pub fn view_of(session: &str, agent: &str, meta: &Value, turns: &[&ChatTurn], window: usize, requests: &[ConversationRequest]) -> ChatView {
    let from = transcript::window_start(turns, window);
    let text = |key: &str| meta[key].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    ChatView {
        rows: transcript::rows_of(&turns[from..]),
        earlier: from as u32,
        in_chat_view: meta["view"] == "conversation",
        agent: text("agent").unwrap_or_default(),
        model: text("model"),
        model_label: model_label(meta),
        model_value: current_choice(meta).and_then(|c| c["value"].as_str()).map(str::to_owned),
        models: model_choices(meta).iter().filter_map(|m| Some(ChatModel { value: m["value"].as_str()?.to_owned(), label: choice_label(m)? })).collect(),
        efforts: current_choice(meta).map(|c| strings(&c["efforts"]).map(|e| ChatEffort { value: e.to_owned(), label: effort_label(e) }).collect()).unwrap_or_default(),
        effort: text("effort"),
        mode_label: mode_label(meta),
        mode_risky: meta["mode"].as_str().is_some_and(|m| mode_info(meta, m).risky),
        mode: text("mode"),
        modes: strings(&meta["modes"]).map(|m| mode_info(meta, m)).collect(),
        status: status_of(meta["status"].as_str().unwrap_or_default()),
        activity: text("activity"),
        turn_started_ms: meta["turn_started_at"].as_i64(),
        error: text("error"),
        ask: ask_of(session, agent, requests),
        commands: crate::commands::commands_of(meta),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool(name: &str, kind: Option<&str>, input: Value, status: &str, output: &str) -> Value {
        let mut tool = json!({"name": name, "input": input, "status": status, "output": output});
        if let Some(kind) = kind {
            tool["kind"] = json!(kind);
        }
        json!({"id": format!("toolu_{name}"), "kind": "tool", "text": "", "tool": tool, "started_at": 1_000})
    }

    fn the_tool(item: Value) -> ChatTool {
        turn_of(&item).unwrap().tool.unwrap()
    }

    #[test]
    fn messages_become_turns_and_what_the_transcript_skips_goes() {
        let cases = [
            (json!({"id": "i1", "kind": "user", "text": "  add a retry  \n"}), Some((ChatRole::User, "add a retry"))),
            (json!({"id": "i2", "kind": "assistant", "text": "Sure.\n\n- one\n- two"}), Some((ChatRole::Assistant, "Sure.\n\n- one\n- two"))),
            (json!({"id": "i3", "kind": "thinking", "text": "hm"}), Some((ChatRole::Thinking, "hm"))),
            (json!({"id": "i4", "kind": "notice", "text": "The agent stopped."}), Some((ChatRole::Notice, "The agent stopped."))),
            (
                json!({"id": "i5", "kind": "event", "text": "<raw>", "event": {"kind": "task", "summary": "Background command \"cargo test\" failed with exit code 1", "failed": true}}),
                Some((ChatRole::Notice, "Background command \"cargo test\" failed with exit code 1")),
            ),
            (json!({"id": "i6", "kind": "event", "text": "", "event": {"kind": "interrupted", "summary": ""}}), Some((ChatRole::Notice, "Interrupted"))),
            (json!({"id": "i7", "kind": "assistant", "text": "", "streaming": false}), None),
            (json!({"id": "i8", "kind": "thinking", "text": " "}), None),
            (json!({"id": "i9", "kind": "assistant", "text": "from a subagent", "parent": "toolu_9"}), None),
            (json!({"id": "i10", "kind": "mystery", "text": "x"}), None),
        ];
        for (item, expected) in cases {
            let got = turn_of(&item).map(|t| (t.role, t.text));
            assert_eq!(got, expected.map(|(r, t)| (r, t.to_owned())), "{item}");
        }
    }

    #[test]
    fn a_streaming_answer_is_a_turn_from_its_first_words() {
        let answer = |text: &str| turn_of(&json!({"id": "a", "kind": "assistant", "text": text, "streaming": true}));
        assert!(answer("").is_none());
        assert!(answer("Su").unwrap().streaming);
    }

    #[test]
    fn only_a_command_that_is_the_summary_reads_as_code() {
        let code = |name: &str, input| the_tool(tool(name, None, input, "done", "")).summary_is_code;
        assert!(code("Bash", json!({"command": "bun test"})));
        assert!(code("Bash", json!({"command": "bun test", "description": "  "})));
        assert!(code("!", json!({"command": "git status"})));
        assert!(!code("Bash", json!({"command": "bun test", "description": "Run the tests"})));
        assert!(!code("Read", json!({"file_path": "a.ts"})));
    }

    #[test]
    fn a_plan_is_text_to_read() {
        let t = the_tool(tool("ExitPlanMode", None, json!({"plan": "1. Add the table\n"}), "asking", ""));
        assert_eq!((t.name.as_str(), t.summary.as_str(), t.plan.as_str()), ("Plan", "", "1. Add the table"));
        assert!(the_tool(tool("Bash", None, json!({"command": "ls", "plan": "x"}), "done", "")).plan.is_empty());
    }

    #[test]
    fn tool_calls_read_as_one_line_by_kind() {
        let cases: Vec<(Value, (&str, &str, &str, ToolState))> = vec![
            (tool("Bash", Some("shell"), json!({"command": "cargo test -p api", "description": "Run the api tests"}), "done", "ok"), ("Shell", "Run the api tests", "", ToolState::Done)),
            (tool("Bash", None, json!({"command": "ls -la\npwd"}), "running", ""), ("Shell", "ls -la", "", ToolState::Running)),
            (tool("commandExecution", None, json!({"command": "git status"}), "failed", "no repo"), ("Shell", "git status", "", ToolState::Failed)),
            (tool("Read", Some("read"), json!({"file_path": "src/lib.rs", "offset": 10, "limit": 40}), "done", "x"), ("Read", "src/lib.rs", "L10-50", ToolState::Done)),
            (tool("Grep", Some("grep"), json!({"pattern": "retry", "path": "src"}), "done", ""), ("Grep", "retry in src", "", ToolState::Done)),
            (tool("Grep", Some("grep"), json!({"pattern": "retry"}), "done", ""), ("Grep", "retry in .", "", ToolState::Done)),
            (tool("Glob", None, json!({"pattern": "**/*.rs"}), "done", ""), ("Glob", "**/*.rs", "", ToolState::Done)),
            (tool("WebFetch", None, json!({"url": "https://example.test/a"}), "done", ""), ("WebFetch", "https://example.test/a", "", ToolState::Done)),
            (tool("Task", None, json!({"description": "Find the callers", "subagent_type": "explore"}), "running", ""), ("Subagent", "Find the callers", "explore", ToolState::Running)),
            (tool("mcp__notes__search", None, json!({"query": "pasta"}), "denied", ""), ("notes: search", "pasta", "", ToolState::Denied)),
            (tool("Write", Some("write"), json!({"file_path": "a.txt", "content": "x"}), "asking", ""), ("Write", "a.txt", "", ToolState::Asking)),
            (tool("Bash", None, json!({"command": "sleep 9"}), "lost", ""), ("Shell", "sleep 9", "", ToolState::Lost)),
        ];
        for (item, (name, summary, badge, state)) in cases {
            let t = the_tool(item.clone());
            assert_eq!((t.name.as_str(), t.summary.as_str(), t.badge.as_str(), t.state), (name, summary, badge, state), "{item}");
        }
    }

    #[test]
    fn a_call_names_its_subagents_and_says_why_one_failed() {
        let with = |children: Value| {
            let mut item = tool("subagent", Some("agent"), json!({"workflow": "parallel"}), "done", "both back");
            item["tool"]["subagents"] = children;
            the_tool(item)
        };
        let find = json!({"id": "a", "title": "Find it", "kind": "scout", "status": "done"});
        let map = json!({"id": "b", "title": "Map it", "kind": "scout", "status": "failed", "error": "rate limited"});
        let one = with(json!([find.clone()]));
        assert_eq!((one.name.as_str(), one.summary.as_str(), one.badge.as_str(), one.output.as_str()), ("Subagent", "Find it", "scout", "both back"));
        let two = with(json!([find, map]));
        assert_eq!((two.name.as_str(), two.summary.as_str(), two.badge.as_str()), ("2 subagents", "Find it, Map it", "1 failed"));
        assert_eq!(two.output, "Map it: rate limited\nboth back");
        let (mut left, mut next) = (find.clone(), find.clone());
        (left["status"], next["status"]) = (json!("running"), json!("queued"));
        assert_eq!(with(json!([left])).badge, "in the background", "the call is over and its subagent is not");
        assert_eq!(with(json!([left, next, map])).badge, "1 failed \u{b7} 2 in the background");
    }

    #[test]
    fn a_row_writes_paths_under_a_home_folder_from_the_tilde() {
        let cases = [
            (r#"cd "/Users/can/Library/Mobile Documents/holder.3mf" && echo ok"#, r#"cd "~/Library/Mobile Documents/holder.3mf" && echo ok"#),
            ("cat /Users/can/a.txt /home/can/b.txt", "cat ~/a.txt ~/b.txt"),
            ("ls /home/can", "ls ~"),
            ("OUT=/Users/can.t/out make -C '/Users/can.t/src'", "OUT=~/out make -C '~/src'"),
            ("ls /var/Users/can/x /Users/ /home", "ls /var/Users/can/x /Users/ /home"),
            ("echo ~/a /tmp/Users/x", "echo ~/a /tmp/Users/x"),
        ];
        for (given, shown) in cases {
            assert_eq!(short_home(given), shown);
        }
        let shell = the_tool(tool("Bash", None, json!({"command": "ls /Users/can/code"}), "done", ""));
        assert_eq!((shell.summary.as_str(), shell.input.as_str()), ("ls ~/code", "ls /Users/can/code"), "the opened row has the command as given");
        let read = the_tool(tool("Read", Some("read"), json!({"file_path": "/Users/can/code/api/src/lib.rs"}), "done", ""));
        assert_eq!(read.summary, "~/code/api/src/lib.rs");
        let grep = the_tool(tool("Grep", Some("grep"), json!({"pattern": "retry", "path": "/home/can/code/api"}), "done", ""));
        assert_eq!(grep.summary, "retry in ~/code/api");
    }

    #[test]
    fn a_shell_call_keeps_its_whole_command_when_the_row_cuts_it() {
        let t = the_tool(tool("Bash", None, json!({"command": "cd x && make\nmake test"}), "done", "built\nok\n"));
        assert_eq!((t.summary.as_str(), t.input.as_str(), t.output.as_str()), ("cd x && make", "cd x && make\nmake test", "built\nok"));
        let plain = the_tool(tool("Bash", None, json!({"command": "ls"}), "done", ""));
        assert_eq!(plain.input, "", "nothing more to show than the row says");
    }

    #[test]
    fn the_person_shell_names_itself() {
        let t = the_tool(tool("!", None, json!({"command": "git log -1"}), "done", "abc"));
        assert_eq!((t.name.as_str(), t.summary.as_str()), ("! Shell", "git log -1"));
    }

    #[test]
    fn a_long_output_is_cut_and_counted() {
        let output = (1..=100).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n");
        let t = the_tool(tool("Bash", None, json!({"command": "seq 100"}), "done", &output));
        assert_eq!(t.output.lines().count(), BODY_LINES);
        assert_eq!(t.hidden_output_lines, 60);
        assert!(t.output.ends_with("line 40"));
    }

    #[test]
    fn todos_read_as_a_checklist() {
        let mut item = tool("TodoWrite", Some("todo"), json!({}), "done", "");
        item["tool"]["todos"] = json!([{"text": "write it", "status": "completed"}, {"text": "test it", "status": "in_progress"}, {"text": "ship it", "status": "pending"}]);
        let t = the_tool(item);
        assert_eq!((t.summary.as_str(), t.output.as_str()), ("1 of 3 done", "[x] write it\n[~] test it\n[ ] ship it"));
    }

    fn lines(diff: &ChatDiff) -> Vec<(DiffKind, &str)> {
        diff.hunks.iter().flat_map(|h| &h.lines).map(|l| (l.kind, l.text.as_str())).collect()
    }

    #[test]
    fn an_edit_shows_old_and_new_text_as_removed_and_added_lines_with_a_little_context() {
        let item = tool("Edit", Some("edit"), json!({"file_path": "src/app.rs", "old_string": "a\nb\nc\nd\ne\nf", "new_string": "a\nb\nc\nD\nD2\ne\nf"}), "done", "updated");
        let t = the_tool(item);
        assert_eq!((t.summary.as_str(), t.badge.as_str(), t.output.as_str()), ("src/app.rs", "+2 -1", ""));
        let d = &t.diffs[0];
        assert_eq!((d.path.as_str(), d.added, d.removed, d.hidden_lines), ("src/app.rs", 2, 1, 0));
        assert_eq!(
            lines(d),
            [(DiffKind::Context, "b"), (DiffKind::Context, "c"), (DiffKind::Removed, "d"), (DiffKind::Added, "D"), (DiffKind::Added, "D2"), (DiffKind::Context, "e"), (DiffKind::Context, "f")]
        );
    }

    #[test]
    fn an_edit_that_failed_keeps_its_output() {
        let t = the_tool(tool("Edit", Some("edit"), json!({"file_path": "a", "old_string": "x", "new_string": "y"}), "failed", "no match"));
        assert_eq!((t.output.as_str(), t.state), ("no match", ToolState::Failed));
    }

    #[test]
    fn a_multi_edit_and_pi_names_make_one_hunk_each() {
        let multi = the_tool(tool("MultiEdit", None, json!({"file_path": "m.ts", "edits": [{"old_string": "a", "new_string": "b"}, {"old_string": "", "new_string": "c\nd"}]}), "done", ""));
        assert_eq!(multi.diffs[0].hunks.len(), 2);
        assert_eq!((multi.diffs[0].added, multi.diffs[0].removed, multi.badge.as_str()), (3, 1, "+3 -1"));
        let pi = the_tool(tool("edit", None, json!({"path": "p.ts", "oldText": "x", "newText": "y"}), "done", ""));
        assert_eq!((pi.diffs[0].path.as_str(), pi.diffs[0].added, pi.diffs[0].removed), ("p.ts", 1, 1));
    }

    #[test]
    fn a_codex_file_change_carries_a_unified_diff_per_file() {
        let input = json!({"files": [
            {"path": "a.rs", "kind": "update", "diff": "--- a/a.rs\n+++ b/a.rs\n@@ -1,2 +1,2 @@\n keep\n-old\n+new\n@@ -9 +9 @@\n-x\n+y\n"},
            {"path": "n.txt", "kind": "add", "diff": "x\ny\n"},
            {"path": "gone.txt", "kind": "delete", "diff": "bye\n"}]});
        let t = the_tool(tool("fileChange", Some("edit"), input, "done", ""));
        assert_eq!(t.diffs.len(), 3);
        let first = &t.diffs[0];
        assert_eq!(first.hunks.iter().map(|h| h.header.as_str()).collect::<Vec<_>>(), ["@@ -1,2 +1,2 @@", "@@ -9 +9 @@"]);
        assert_eq!(lines(first), [(DiffKind::Context, "keep"), (DiffKind::Removed, "old"), (DiffKind::Added, "new"), (DiffKind::Removed, "x"), (DiffKind::Added, "y")]);
        assert_eq!((t.diffs[1].added, t.diffs[1].removed), (2, 0));
        assert_eq!((t.diffs[2].added, t.diffs[2].removed), (0, 1));
        assert_eq!(t.badge, "+4 -3");
    }

    #[test]
    fn a_diff_is_cut_at_forty_lines_and_counts_the_rest() {
        let new = (1..=100).map(|n| format!("row {n}")).collect::<Vec<_>>().join("\n");
        let t = the_tool(tool("Edit", Some("edit"), json!({"file_path": "big.txt", "old_string": "", "new_string": new}), "done", ""));
        let d = &t.diffs[0];
        assert_eq!((d.added, d.hidden_lines), (100, 60));
        assert_eq!(d.hunks.iter().map(|h| h.lines.len()).sum::<usize>(), DIFF_LINES);
        assert_eq!(t.badge, "+100 -0", "the counts are of the whole change");
    }

    #[test]
    fn the_cut_falls_across_hunks_and_drops_the_hunks_it_never_reaches() {
        let hunk = |n: usize| format!("@@ -{n} +{n} @@\n{}", (0..30).map(|i| format!("+l{n}_{i}\n")).collect::<String>());
        let diff = format!("{}{}{}", hunk(1), hunk(40), hunk(80));
        let d = cut("f".into(), from_unified(&diff));
        assert_eq!((d.hunks.len(), d.hunks[0].lines.len(), d.hunks[1].lines.len(), d.hidden_lines), (2, 30, 10, 50));
    }

    #[test]
    fn a_write_shows_its_content_as_added_lines() {
        let t = the_tool(tool("Write", Some("write"), json!({"file_path": "n.md", "content": "# T\nbody\n"}), "done", "written"));
        assert_eq!((t.diffs[0].added, t.diffs[0].removed, t.output.as_str()), (2, 0, ""));
    }

    fn view(items: Vec<Value>, meta: Value, window: usize) -> ChatView {
        let turns: Vec<ChatTurn> = items.iter().filter_map(turn_of).collect();
        let requests = needs_you::decode_requests(&json!({"items": items}));
        view_of("local/s-1", "claude", &meta, &turns.iter().collect::<Vec<_>>(), window, &requests)
    }

    #[test]
    fn the_view_windows_the_turns_and_counts_the_earlier_ones() {
        let items: Vec<Value> = (0..10).map(|n| json!({"id": format!("m{n}"), "kind": "user", "text": format!("hi {n}")})).collect();
        let v = view(items, json!({"view": "conversation", "status": "idle", "agent": "claude"}), 4);
        assert_eq!((v.earlier, v.turns().len(), v.turns()[0].text.as_str(), v.turns()[3].text.as_str()), (6, 4, "hi 6", "hi 9"));
        assert!(v.in_chat_view);
    }

    #[test]
    fn a_message_the_agent_never_got_says_why() {
        let sent = |not_sent: Value| turn_of(&json!({"id": "u9", "kind": "user", "text": "Add limits", "not_sent": not_sent})).unwrap().not_sent;
        let held = |reason: &str, hint: Option<&str>| Some(NotSent { reason: reason.into(), hint: hint.map(str::to_owned) });
        assert_eq!(sent(json!({"reason": "The agent stopped reading.", "text": "Add limits"})), held("The agent stopped reading.", None));
        assert_eq!(sent(json!({"reason": "r", "hint": "A new message starts it again.", "text": "t"})), held("r", Some("A new message starts it again.")));
        assert_eq!(sent(Value::Null), None);
    }

    #[test]
    fn the_view_carries_the_status_and_the_live_line() {
        let v = view(vec![], json!({"view": "conversation", "agent": "claude", "model": "opus", "status": "working", "activity": "Running cargo test", "turn_started_at": 5_000, "error": ""}), 60);
        assert_eq!((v.status, v.activity.as_deref(), v.turn_started_ms, v.model.as_deref(), v.error), (ChatStatus::Working, Some("Running cargo test"), Some(5_000), Some("opus"), None));
        let terminal = view(vec![], json!({"view": "terminal", "agent": "", "status": "stopped"}), 60);
        assert!(!terminal.in_chat_view && terminal.status == ChatStatus::Stopped && terminal.agent.is_empty());
    }

    fn claude_meta() -> Value {
        json!({"view": "conversation", "agent": "claude", "model": "claude-opus-4-8", "effort": "high", "mode": "plan",
            "models": [
                {"value": "opus", "label": "Opus 4.8", "resolved": "claude-opus-4-8", "efforts": ["low", "high", "xhigh"]},
                {"value": "haiku", "label": "Haiku 4"},
                {"value": "default", "label": "Default (recommended)", "runs": "Opus 5.5"}],
            "modes": ["default", "plan", "bypassPermissions"]})
    }

    #[test]
    fn the_model_chip_names_the_listed_model_and_the_effort() {
        let v = view(vec![], claude_meta(), 60);
        assert_eq!(
            (v.model_label.as_str(), v.model_value.as_deref(), v.effort.as_deref()),
            ("Opus 4.8 \u{b7} High", Some("opus"), Some("high")),
            "a model the agent runs as its resolved id is found by it"
        );
        assert_eq!(v.models.iter().map(|m| (m.value.as_str(), m.label.as_str())).collect::<Vec<_>>(), [("opus", "Opus 4.8"), ("haiku", "Haiku 4"), ("default", "Default (Opus 5.5)")]);
        assert_eq!(v.efforts.iter().map(|e| (e.value.as_str(), e.label.as_str())).collect::<Vec<_>>(), [("low", "Low"), ("high", "High"), ("xhigh", "Extra high")]);
        let haiku = view(vec![], json!({"model": "haiku", "models": claude_meta()["models"].clone()}), 60);
        assert_eq!((haiku.model_label.as_str(), haiku.efforts.is_empty()), ("Haiku 4", true), "a model with no effort levels offers none");
        let default = view(vec![], json!({"model": "default", "models": claude_meta()["models"].clone()}), 60);
        assert_eq!((default.model_label.as_str(), default.models[2].label.as_str()), ("Opus 5.5", "Default (Opus 5.5)"), "the chip names the model an alias runs; the menu keeps the alias");
        let effort_default = view(vec![], json!({"model": "default", "effort": "default", "models": claude_meta()["models"].clone()}), 60);
        assert_eq!(effort_default.model_label, "Opus 5.5", "the default effort adds no words");
        let unlisted = view(vec![], json!({"model": "gpt-9", "models": claude_meta()["models"].clone()}), 60);
        assert_eq!((unlisted.model_label.as_str(), unlisted.model_value), ("gpt-9", None));
        let none = view(vec![], json!({"view": "conversation", "agent": "pi", "model": "x/y"}), 60);
        assert!(none.model_label.is_empty() && none.models.is_empty(), "no list, no chip");
    }

    #[test]
    fn the_mode_chip_uses_the_daemons_words_then_the_known_table_and_flags_a_risky_mode() {
        let v = view(vec![], claude_meta(), 60);
        assert_eq!((v.mode_label.as_str(), v.mode_risky, v.mode.as_deref()), ("Plan", false, Some("plan")));
        assert_eq!(v.modes.iter().map(|m| m.label.as_str()).collect::<Vec<_>>(), ["Default", "Plan", "Bypass permissions"]);
        assert!(v.modes[2].risky && !v.modes[2].hint.is_empty());
        let mut sent = claude_meta();
        sent["mode"] = json!("bypassPermissions");
        sent["mode_info"] = json!([{"value": "bypassPermissions", "label": "YOLO", "hint": "no checks", "cycles": false, "risky": true}]);
        let v = view(vec![], sent.clone(), 60);
        assert_eq!((v.mode_label.as_str(), v.mode_risky, v.modes[2].hint.as_str()), ("Bypass", true, "no checks"), "a known mode gets its short word, the menu keeps the daemon's label");
        assert_eq!(v.modes[2].label, "YOLO");
        sent["mode"] = json!("sandboxed");
        sent["modes"] = json!(["sandboxed"]);
        sent["mode_info"] = json!([{"value": "sandboxed", "label": "Sandboxed", "hint": "", "cycles": false, "risky": false}]);
        assert_eq!(view(vec![], sent, 60).mode_label, "Sandboxed", "an unknown mode keeps the daemon's label");
        let codex = view(vec![], json!({"agent": "codex", "mode": "auto", "modes": ["read-only", "auto"]}), 60);
        assert_eq!((codex.mode_label.as_str(), codex.modes[1].hint.as_str()), ("Auto", "edits the workspace, asks for more"));
        let unset = view(vec![], json!({"agent": "claude", "modes": ["default"]}), 60);
        assert_eq!(unset.mode_label, "Default");
        assert!(view(vec![], json!({"agent": "pi"}), 60).mode_label.is_empty(), "pi has no modes and no chip");
    }

    #[test]
    fn a_tool_that_asks_for_leave_is_docked_with_allow_and_deny() {
        let mut asking = tool("Bash", Some("shell"), json!({"command": "rm -rf build"}), "asking", "");
        asking["tool"]["request"] = json!("r7");
        let v = view(vec![asking], json!({"view": "conversation", "status": "blocked"}), 60);
        let ask = v.ask.unwrap();
        assert_eq!((ask.request.as_str(), ask.source, ask.question.as_str()), ("r7", NeedsYouSource::Permission, "Allow Bash: rm -rf build"));
        assert_eq!(ask.options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(), ["Allow", "Deny"]);
        assert!(ask.options.iter().all(|o| o.answer.is_some()));
    }

    #[test]
    fn a_single_question_docks_one_tap_per_option_and_two_questions_dock_none() {
        let question = |questions: Value| {
            let mut item = tool("AskUserQuestion", None, json!({"questions": questions}), "asking", "");
            item["tool"]["request"] = json!("r8");
            view(vec![item], json!({"view": "conversation", "status": "blocked"}), 60).ask.unwrap()
        };
        let one = question(json!([{"question": "Which store?", "options": [{"label": "SQLite"}, {"label": "Postgres", "description": "Heavier"}]}]));
        assert_eq!((one.source, one.question.as_str(), one.options.len()), (NeedsYouSource::ConversationQuestion, "Which store?", 2));
        assert!(one.options.iter().all(|o| o.answer.is_some()));
        let two = question(json!([{"question": "A?", "options": [{"label": "a"}]}, {"question": "B?", "options": [{"label": "b"}]}]));
        assert!(two.options.iter().all(|o| o.answer.is_none()), "the phone sends no partial answer");
    }
}
