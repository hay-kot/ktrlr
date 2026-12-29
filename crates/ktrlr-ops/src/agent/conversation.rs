//! Conversation ops: a session's agent driven through its CLI's structured mode
//! (claude's stream-json, codex's app server, pi's rpc mode) instead of its terminal, so a client can draw the
//! conversation as messages, tool calls and approvals. Experimental: the app
//! offers it behind the `conversation` feature, which is off by default.

use clap::{Args, ValueEnum};
use ktrlr_proto::{ErrorKind, RpcError};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

use crate::core::tasks::is_false;
use crate::{Effect, Layer, Op, Spec, Validate};

const TOOLSET: &str = "sessions";

/// The agent a call names: `agent`, or `terminal`, which older clients send for it. Both given and different fails
/// with kind invalid. Neither: None, and the daemon picks by its addressing rule.
pub fn named_agent<'a>(agent: Option<&'a str>, terminal: Option<&'a str>) -> Result<Option<&'a str>, RpcError> {
    match (agent, terminal) {
        (Some(agent), Some(terminal)) if agent != terminal => {
            Err(RpcError::new(ErrorKind::Invalid, format!("agent {agent:?} and terminal {terminal:?} differ")).hint("terminal is the old name of agent: give only agent"))
        }
        (Some(name), _) | (None, Some(name)) => {
            if name.trim().is_empty() {
                return Err(RpcError::new(ErrorKind::Invalid, "agent is empty"));
            }
            Ok(Some(name))
        }
        (None, None) => Ok(None),
    }
}

/// An op input that names an agent of a session by `agent`, or by `terminal` as older clients do.
pub trait NamesAgent {
    fn agent_fields(&self) -> (Option<&str>, Option<&str>);

    /// The agent the call names, if any (`named_agent`).
    fn agent_name(&self) -> Result<Option<&str>, RpcError> {
        let (agent, terminal) = self.agent_fields();
        named_agent(agent, terminal)
    }
}

macro_rules! names_agent {
    ($($input:ty),+) => {$(
        impl NamesAgent for $input {
            fn agent_fields(&self) -> (Option<&str>, Option<&str>) {
                (self.agent.as_deref(), self.terminal.as_deref())
            }
        }
    )+};
}

/// The tool item an adapter makes for an agent's own ask channel that has no tool of its own (ACP elicitation, pi's
/// dialogs). Its input is codex's request_user_input shape: `{"questions": [{"id", "header", "question", "options",
/// "multiSelect", "isOther"}]}`, plus keys only the adapter reads back. A question with `multiline: true` takes text of
/// several lines that starts as its `prefill`, and takes an empty text too.
pub const QUESTION_TOOL: &str = "ask_person";

/// A model the agent offers, as `conversation.model` takes it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ModelChoice {
    /// What `conversation.model` takes and the CLI's `--model` names: claude's alias (`opus`), codex's model id, pi's `provider/id`.
    pub value: String,
    /// The name to show ("Opus 5.5").
    pub label: String,
    /// The id the CLI reports the model by while it runs, when that differs from `value` (claude's alias `opus` runs as
    /// `claude-opus-4-8`), so a record that names the running model finds its choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved: Option<String>,
    /// The effort levels this model takes, lowest first; empty when it has no such choice.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
    /// The name of the model this choice runs, when `label` does not say it: claude's `default` ("Default
    /// (recommended)") runs Opus 5.5. Absent from an older daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runs: Option<String>,
}

/// How much of its context window the conversation fills, as the agent last reported it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ContextUse {
    /// Tokens in the context: the prompt of the agent's last model call.
    pub used: u64,
    /// The model's context window in tokens.
    pub window: u64,
    /// `used` as a percent of `window`, 0 to 100.
    pub percent: u8,
}

impl ContextUse {
    /// None when the window is unknown or zero.
    pub fn of(used: u64, window: u64) -> Option<ContextUse> {
        (window > 0).then(|| ContextUse { used, window, percent: (used.saturating_mul(100) / window).min(100) as u8 })
    }
}

/// A slash command or skill the agent offers, as its own CLI listed it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CommandChoice {
    /// The name as the agent lists it, without its prefix (`compact`, `skill:review`).
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// What the command takes after its name (`[PR_NUMBER]`), when the agent says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// `command`, `skill`, or `terminal`: a command only the agent's own terminal runs (`/login`), which a client runs
    /// by switching to the terminal with it as `send`.
    pub kind: String,
    /// The text that runs it, in the agent's own syntax: `/compact` (claude, pi), `$review` (a codex skill).
    pub insert: String,
}

/// Where a session's agent runs: its terminal (the default) or the conversation runtime.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum AgentView {
    #[default]
    Terminal,
    Conversation,
}

impl AgentView {
    pub fn as_str(self) -> &'static str {
        match self {
            AgentView::Terminal => "terminal",
            AgentView::Conversation => "conversation",
        }
    }
}

/// What the conversation runtime is doing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConversationStatus {
    /// No agent process: the next send starts one.
    #[default]
    Stopped,
    /// The process starts and loads the conversation.
    Starting,
    Idle,
    Working,
    /// A tool waits for an answer (`conversation.answer`).
    Blocked,
}

impl ConversationStatus {
    /// The word a session's status shows for it, as agent terminals report theirs.
    pub fn session_status(self) -> Option<&'static str> {
        match self {
            ConversationStatus::Stopped => None,
            ConversationStatus::Starting | ConversationStatus::Working => Some("working"),
            ConversationStatus::Idle => Some("idle"),
            ConversationStatus::Blocked => Some("blocked"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    /// What the person sent.
    User,
    /// The agent's answer text (markdown).
    Assistant,
    /// The agent's visible reasoning.
    Thinking,
    /// One tool call with its input, output and approval.
    Tool,
    /// Something the runtime says about the conversation: a start, a failure, an interrupt.
    Notice,
    /// A message the agent's harness put in the conversation, not the person's words: a background task's end, hook
    /// feedback, a summary after compaction, a message from another session. `event` says which; `text` is the raw message.
    Event,
}

/// What a harness message is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    /// A background command or agent ended.
    Task,
    /// A hook's feedback that woke the agent.
    Hook,
    /// A reminder the harness added for the agent.
    Reminder,
    /// The earlier turns were compacted into a summary.
    Compacted,
    /// A message from another session or agent.
    Message,
    /// A shell command the person ran in the agent's prompt, or its output.
    Command,
    /// The person interrupted the turn.
    Interrupted,
    /// A skill the person ran with its command. `summary` is what they typed; `text` is the skill's Markdown the
    /// agent got, empty while the daemon has not read it.
    Skill,
    /// A command of the agent's own that the person ran (`/compact`, `/context`). `summary` is what they typed; `text`
    /// is what the command printed, empty until it does.
    Slash,
    /// The person cleared the agent's context (`/clear`): the agent no longer sees the turns before this row, and runs
    /// on under a new conversation id.
    Cleared,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HarnessEvent {
    pub kind: EventKind,
    /// One line for the row ("Background command \"cargo test\" failed with exit code 1").
    pub summary: String,
    /// The event reports a failure: a task that failed or was killed.
    #[serde(default, skip_serializing_if = "is_false")]
    pub failed: bool,
}

/// An image in a message or a tool's result. Its bytes come from `conversation.image`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ImageRef {
    /// The id to read it with; stable for the same image in the same conversation.
    pub id: String,
    /// The file name, or the agent's label (`Image #2`).
    pub name: String,
    /// `image/png` and the like; empty when the daemon could not tell.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub media_type: String,
    /// Where the image came from on the session's machine, when the agent said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The daemon can answer its bytes, as far as it knows. False for a file that was gone when the history was read or when `conversation.image` asked for it.
    pub available: bool,
    /// Why the daemon cannot answer the image's bytes, as words a person reads ("Image not shared: too large"). None while the bytes are only on their way, and always None for a session's own conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    #[default]
    Running,
    /// Waits for `conversation.answer`.
    Asking,
    Done,
    Failed,
    /// The person declined it.
    Denied,
    /// The agent's process ended before it said how the call ended: a claude background subagent whose end the
    /// transcript does not have when the daemon reads it again. It may have finished or not; nothing will report it.
    /// Also a question that nobody answered in the time its agent gave it, which its `output` then says.
    Lost,
}

/// What a tool does, as ktrlr groups tools for display.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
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
}

/// Where a step of an agent's todo list stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

/// One step of an agent's todo list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TodoStep {
    pub text: String,
    pub status: TodoStatus,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ToolCall {
    /// The agent's tool name (`Bash`, `Edit`, `Read`, an MCP tool's full name).
    pub name: String,
    /// The tool's input as the agent sent it.
    pub input: Value,
    /// The tool's result text, once it ran.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output: String,
    pub status: ToolStatus,
    /// The id to answer an approval with, while `status` is `asking`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    /// What the tool does, as ktrlr groups tools for display. Absent for a tool it does not group (MCP tools, unknown
    /// ones) and from a daemon older than the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ToolKind>,
    /// The agent's todo list as of this call. The daemon sets it for a `todo` kind call and leaves it empty for any
    /// other, so a view needs no knowledge of an agent's own tool input.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub todos: Vec<TodoStep>,
    /// The tokens a subagent's call used so far, as the agent reports them (claude's `task_progress` and
    /// `task_notification`). Absent for any other call and when the agent does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    /// The shell or monitor this call left running in the background (claude's `run_in_background` Bash, Monitor). The
    /// call itself ends when the agent answers it; this says how the task it started stands. Read its output with
    /// `conversation.task_output` and stop it with `conversation.task_stop`. Absent for any other call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<BackgroundTask>,
    /// The subagents this call started, in the order the agent lists them. Empty for any other call, and from an adapter
    /// that does not report them: claude's Agent call stands for its one subagent itself.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subagents: Vec<Subagent>,
    /// The id of the call that made this one: a tool can run other tools (pi's `parentToolCallId`). A view shows it under
    /// that call, and one that started subagents in a row of its own too. Not the item's `parent`, which marks a subagent's
    /// own record. Absent for a call the agent made itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nested_in: Option<String>,
    /// On a guest's machine, the share's id for this ask while it is `asking`: `share.answer` takes it. Never the host's `request`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_ask: Option<String>,
    /// Only the host may allow this ask; a guest may decline it. On the host, the agent's own asks that stand for more than one call (a plan, a
    /// folder grant, a mode switch, an allow with no once option). On a guest's machine also an ask whose input no guest read whole.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub host_only: bool,
    /// Why the agent asks, in its own words (codex's `reason` on an approval): plain text on one line, at most 500 characters. Absent when the
    /// agent gives none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The guest who answered it through a share. Absent when the host answered and from an older daemon. On a guest's machine, someone on
    /// another share of the conversation has a neutral name and no place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_by: Option<MessageFrom>,
}

/// Where a subagent stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SubagentStatus {
    /// It has not started yet. A view counts it as running.
    Queued,
    #[default]
    Running,
    Done,
    /// `error` says why, when the agent does.
    Failed,
    /// Someone stopped it, or the call it belongs to.
    Stopped,
    /// Its call ended before anyone said how the subagent did: nothing will report it.
    Lost,
}

impl SubagentStatus {
    /// Whether it still has work to do.
    pub fn open(self) -> bool {
        matches!(self, SubagentStatus::Queued | SubagentStatus::Running)
    }
}

/// One subagent of a tool call.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Subagent {
    /// The agent's own id for it, unique inside the call only. A view keys its rows by the call's id and this one.
    pub id: String,
    pub title: String,
    /// Its profile (`worker`, `Explore`), when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub status: SubagentStatus,
    /// What it did last, in one line (`bash: cargo test`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<String>,
    /// Why it failed, in one line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The tokens it used so far.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    /// The model it runs on, written as the conversation's own `model` is, so the two can be compared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// When the daemon saw it start and end (ms since the Unix epoch). Absent for one read back from the agent's history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<u64>,
    /// Whether `conversation.subagent_stop` can stop it now. False once it has ended, and from a daemon older than the field.
    #[serde(default, skip_serializing_if = "is_false")]
    pub can_stop: bool,
    /// Why it cannot be stopped, in one sentence for the person. Only while it is queued or running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_note: Option<String>,
    /// Whether `conversation.subagent_show` knows where its transcript is. Opening it can still fail. False from a daemon older than the field.
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_transcript: bool,
}

/// Where a background shell stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BackgroundStatus {
    #[default]
    Running,
    /// It exited with code 0.
    Completed,
    /// It exited with another code (`exit_code`) or could not run.
    Failed,
    /// Someone stopped it: the person, the agent, or the agent's own exit.
    Stopped,
    /// The agent's process ended before it said how the task ended: nothing will report it.
    Lost,
}

/// A shell or monitor an agent runs in the background, past the call that started it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BackgroundTask {
    /// The agent's own id for the task (claude's `b48rh7s0l`).
    pub id: String,
    pub status: BackgroundStatus,
    /// How it exited, when the agent said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// When it started (ms since the Unix epoch): as the agent said, else when the daemon saw it. One read back from the agent's history can
    /// lack it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<u64>,
    /// How long it ran, once it ended and the agent said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    /// One line on how it ended, in the agent's words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// The file the agent writes its output to, on the session's machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_file: Option<String>,
}

impl BackgroundTask {
    pub fn running(&self) -> bool {
        self.status == BackgroundStatus::Running
    }
}

/// One entry of a conversation. Its id is stable: an update replaces the entry with the same id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Item {
    pub id: String,
    pub kind: ItemKind,
    /// The text of a user, assistant, thinking or notice entry; empty for a tool. A `Skill` tool call's loaded Markdown
    /// is its `tool.output`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<ToolCall>,
    /// What an `event` item is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<HarnessEvent>,
    /// Images the person attached or a tool answered, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageRef>,
    /// The text still grows, or a tool's input is still being written.
    #[serde(default, skip_serializing_if = "is_false")]
    pub streaming: bool,
    /// When the daemon saw the entry start (ms since the Unix epoch). Absent for entries read back from the agent's
    /// own history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<u64>,
    /// When it settled: a thought or answer stopped growing, a tool finished, failed or was declined.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<u64>,
    /// The tool call of the subagent that wrote this entry (claude's `parent_tool_use_id`): a client shows it under
    /// that call, not in the main transcript.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Set on a message of the person's that the agent never took: why, and what to send again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_sent: Option<NotSent>,
    /// The share guest who sent a `user` entry, set only on a message the host's daemon sent for that guest and logged as approved.
    /// `text` then holds the guest's words without the `<guest name="...">` block the agent got. Text that only looks like such a
    /// block is never trusted. Absent on the host's own messages and from a daemon older than the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<MessageFrom>,
}

/// Who sent a message that came from a share's guest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MessageFrom {
    /// The guest's place in `share`, from 1. Places start at 1 again in every share, so a client colours the guest by it, or shows the
    /// guest as itself, only while it looks at that share. On a guest's machine it is set only for a message of the share the guest is in,
    /// and absent for one from an earlier share.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guest: Option<u8>,
    /// The host's id of the share the message came through. Set by the host's daemon; absent on a guest's machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share: Option<String>,
    /// The guest's name as the host shows it: cleaned and at most 40 characters.
    pub name: String,
}

/// A message that did not reach the agent. To send it again, call `conversation.send` with this text and these
/// attachments and the item's id in `replaces`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NotSent {
    /// Why, in words for the person.
    pub reason: String,
    /// What became of the agent when the failure ended it, and what a new send does. The conversation's `error` says the
    /// same, so a client that shows this leaves that out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// The files that went with it, as absolute paths on the session's machine.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
}

/// How a client shows one permission mode.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ModeInfo {
    /// The mode word `conversation.mode` takes.
    pub value: String,
    /// The mode's name in a chip or menu.
    pub label: String,
    /// One line on what the mode lets the agent do; empty when there is none.
    pub hint: String,
    /// Whether Shift+Tab cycles through this mode.
    pub cycles: bool,
    /// Whether the mode runs with little or no check on the agent, so a client draws it in the warning tone.
    pub risky: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConversationView {
    pub session: String,
    pub machine: String,
    /// The agent this conversation belongs to, by its name: the same as `agent_name`, kept so that an older app or hub reads it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    /// The name of the agent this conversation belongs to, as every op takes it in `agent`. Absent from a daemon older than the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    pub view: AgentView,
    pub status: ConversationStatus,
    /// The agent program (such as `claude`, `codex`, `pi` or `gemini`), or empty when the session's agent has no structured mode.
    pub agent: String,
    /// The id the agent keeps the conversation under, once known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session_id: Option<String>,
    /// The person's first message, on one line and cut short, for the tab's tooltip; absent until there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_prompt: Option<String>,
    /// When an entry last started or settled (ms since the Unix epoch), for the tab's tooltip; absent while only
    /// entries read back from the agent's own history are known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_ms: Option<u64>,
    /// The entries, oldest first. A `conversation.changed` event that only moves the status leaves the field out; one
    /// that has it replaces every item the client holds.
    #[serde(default)]
    pub items: Vec<Item>,
    /// Why the last start or turn failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// When the running turn started (ms since the Unix epoch), for its elapsed time; absent while no turn runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_started_at: Option<u64>,
    /// What the agent does right now, in words for a live status line ("Thinking", "Running cargo test",
    /// "Writing lib.rs"); absent while no turn runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    /// The agent's permission mode, as its CLI names it (claude: `default`, `acceptEdits`, `plan`, `auto`, `dontAsk`,
    /// `bypassPermissions`; codex: `read-only`, `auto`, `full-access`); absent until known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// The modes `conversation.mode` takes for this agent; empty when the agent has none (pi).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modes: Vec<String>,
    /// How to show each of `modes`, in the same order; empty for an agent with no modes and from a daemon older
    /// than the field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mode_info: Vec<ModeInfo>,
    /// The agent's model, as its CLI names it: the session's choice, else the one the running agent reported; absent until known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The agent's effort level (thinking level), as its CLI names it; absent until chosen or reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The models `conversation.model` takes, as the running agent listed them; empty until it has, and for an
    /// agent that cannot list them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<ModelChoice>,
    /// How full the context window is, as the running agent reported it (claude's usage, codex's token usage, pi's
    /// session stats); absent until it has reported both the tokens and the window, and from an older daemon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<ContextUse>,
    /// The agent's slash commands and skills, as its running process listed them (claude `initialize`, codex
    /// `skills/list`, pi `get_commands`); empty until it has.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<CommandChoice>,
    /// What each finished turn changed in the session's checkout, oldest first; empty for a folder outside git. A
    /// `conversation.changed` event that does not change them leaves the field out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turns: Vec<TurnChanges>,
    /// The prompts queued for the agent (`conversation.queue`), in the order they go out; empty when none waits.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queue: Vec<QueuedMessage>,
    /// How many finished `!command` runs of the host go to the agent in front of the next plain message, which includes a guest's approved one.
    /// Zero when none waits.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub shell_waiting: u32,
    /// What `conversation.send` does while a turn runs, as the agent's protocol allows: absent until the agent's process is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steer: Option<Steer>,
    /// The status texts the agent's extensions show (pi's `setStatus`), one line each, sorted by key; empty when none does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extension_statuses: Vec<ExtensionText>,
    /// The blocks of text lines the agent's extensions show beside the conversation (pi's `setWidget`), sorted by key; empty when none does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extension_widgets: Vec<ExtensionText>,
}

/// A text an extension of the agent keeps on screen until it changes it or takes it away. It has no terminal colours.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ExtensionText {
    /// The extension's own name for it, unique among the conversation's statuses or widgets.
    pub key: String,
    pub text: String,
}

fn is_zero(count: &u32) -> bool {
    *count == 0
}

/// How a message sent during a turn reaches the agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Steer {
    /// The agent's protocol takes it mid-turn, and the agent reads it at its next safe step.
    Native,
    /// The protocol has no steer: the daemon holds the message at the front of the queue and writes it when the turn ends.
    AfterTurn,
}

/// A prompt held in a conversation's queue until the agent's turn ends.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct QueuedMessage {
    /// The id the client gave it in `conversation.queue`.
    pub id: String,
    pub text: String,
    /// The files that go with it, as absolute paths on the session's machine.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
    /// Its place in the conversation's queue, oldest first. Only the order of `seq` means something, not its size.
    pub seq: i64,
    /// The share guest whose message this is, as on a user entry (`Item::from`); `text` then holds the guest's words alone. Absent on
    /// the host's own prompts and from a daemon older than the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<MessageFrom>,
}

/// What one finished turn changed in the session's checkout: the work tree when the turn ended against the work tree
/// when it began, whoever made the change (the agent's edits and commands, or the person's own during the turn).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TurnChanges {
    /// When the turn began and ended (ms since the Unix epoch).
    pub started_at: u64,
    pub ended_at: u64,
    /// The snapshots of the work tree, for `diff.*` with base `turn`. Git removes them a while after the turn.
    pub before: String,
    pub after: String,
    /// How many files changed, and their added and removed lines.
    pub changed: u32,
    pub additions: u32,
    pub deletions: u32,
    /// The changed files sorted by path, at most 200 (`changed` counts them all).
    pub files: Vec<gitdiff::ChangedFile>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ConversationRef {
    /// The session's id, or an active session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The agent, by its name in the session (`claude`, `pi-2`): one of the session's agents that is not closed.
    /// Absent: the calling agent itself, else the session's only agent. A session with several agents fails and lists them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// The same as agent, as older clients name it. Both given and different fails with kind invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub terminal: Option<String>,
}

names_agent!(ConversationRef);

impl Validate for ConversationRef {
    fn validate(&self) -> Result<(), RpcError> {
        self.agent_name().map(drop)
    }
}

pub struct ConversationShow;

impl Op for ConversationShow {
    const SPEC: Spec = Spec {
        name: "conversation.show",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Show a session's agent conversation as items (experimental)",
        guidance: "Answer the session's agent view (terminal or conversation), the conversation runtime's status and the conversation's items, oldest first: \
                   user and assistant messages, thinking, tool calls with their input, output and approval state, and notices. \
                   A session in the terminal view answers no items. agent is empty when the session's agent has no structured mode (claude, codex and pi, and gemini, copilot and opencode through ACP, have one so far). \
                   agent picks one of the session's agents by name (terminal is its old name): each agent has its own conversation, view and settings. Absent, it is the calling agent when it runs in this session, else the session's only agent. A session with several agents fails and lists them. A name that is no agent of the session, or an agent that is closed, fails with kind invalid and lists the names. \
                   Events: conversation.item carries one changed item with the session and agent_name (and terminal, the same name, for an older app or hub); conversation.changed carries the view, with items only when the whole list replaces what a client holds: the agent's record was read again, or an item went in before others.",
    };
    type In = ConversationRef;
    type Out = ConversationView;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ConversationViewIn {
    /// The session's id, or an active session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The agent, by its name in the session (`claude`, `pi-2`): one of the session's agents that is not closed.
    /// Absent: the calling agent itself, else the session's only agent. A session with several agents fails and lists them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// The same as agent, as older clients name it. Both given and different fails with kind invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub terminal: Option<String>,
    /// terminal or conversation.
    #[arg(index = 2)]
    pub view: AgentView,
    /// Switch although the agent is working: its turn is cut off.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub force: bool,
    /// Text the agent's terminal is sent once it is ready, such as a terminal-only command (`/login`). Only with view
    /// terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub send: Option<String>,
}

impl Validate for ConversationViewIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.send.is_some() && self.view != AgentView::Terminal {
            return Err(RpcError::new(ErrorKind::Invalid, "send goes with view terminal"));
        }
        self.agent_name().map(drop)
    }
}

pub struct ConversationSwitch;

impl Op for ConversationSwitch {
    const SPEC: Spec = Spec {
        name: "conversation.switch",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Move a session's agent between its terminal and the conversation view (experimental)",
        guidance: "Hand the agent's conversation from one process to the other: the conversation id stays, the process changes. \
                   To conversation: the agent terminal closes and the runtime starts the agent's structured process on the same conversation at once, idle until the first message, so it can list its models (claude --resume; codex thread/resume, which also loads the history; pi --session-id); the items load from the agent's own record. A codex session that has no thread yet gets the one codex picks on the first message, stored as agent_session_id. \
                   To terminal: the runtime's process ends and the agent terminal starts again with the agent's resume line. \
                   A working agent fails with kind conflict unless force. A session whose agent has no structured mode fails with kind invalid. \
                   With send, the agent terminal is sent that text once it reports ready (up to 30 s), for commands only the terminal runs: the view's commands of kind terminal. \
                   agent switches one agent of the session, by name (absent: as conversation.show picks it); only that agent's terminal closes or starts again. ktrlr starts an extra claude or pi with its own conversation id, and finds an extra codex's thread as the newest one no other agent of the session holds. \
                   Answers the conversation view.",
    };
    type In = ConversationViewIn;
    type Out = ConversationView;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ConversationSendIn {
    /// The session's id, or an active session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The agent, by its name in the session (`claude`, `pi-2`): one of the session's agents that is not closed.
    /// Absent: the calling agent itself, else the session's only agent. A session with several agents fails and lists them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// The same as agent, as older clients name it. Both given and different fails with kind invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub terminal: Option<String>,
    /// The message to the agent. May be empty when attachments are given.
    #[arg(index = 2, default_value = "")]
    #[serde(default)]
    pub text: String,
    /// Files to send with the message, as absolute paths on the session's machine (`conversation.attach` puts a file there).
    #[arg(long = "attach")]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
    /// Starts the session first when it is stopped, as `session.start` does, so the message resumes its conversation.
    /// Without it a stopped session refuses the message.
    #[arg(long)]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub start: bool,
    /// The id of an item with `not_sent`: this message takes its place. Fails with kind not_found when the conversation
    /// holds no such item, so a message that is already on its way again does not go twice. An agent with no steer holds the
    /// message in the queue while a turn runs; the item leaves `not_sent` at once.
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<String>,
}

impl Validate for ConversationSendIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.text.trim().is_empty() && self.attachments.is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "text is empty"));
        }
        if let Some(path) = self.attachments.iter().find(|p| !absolute_on_any_os(p)) {
            return Err(RpcError::new(ErrorKind::Invalid, format!("attachment {path} is not an absolute path")));
        }
        self.agent_name().map(drop)
    }
}

/// The paths are the session's machine's, which can run another OS than the one checking them, so this reads them as
/// text instead of with `Path::is_absolute`.
fn absolute_on_any_os(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with(['/', '\\']) || (bytes.len() > 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'/' | b'\\'))
}

pub struct ConversationSend;

impl Op for ConversationSend {
    const SPEC: Spec = Spec {
        name: "conversation.send",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Send a message to a session's agent in the conversation view (experimental)",
        guidance: "Start the agent's process when none runs (resuming the session's conversation), then send the message as the next turn. \
                   A message sent while the agent works steers the running turn: the agent takes it at its next safe step (the view's steer says how: native, or after_turn when the agent has no steer and the daemon queues the message at the front of the conversation's queue to go when the turn ends). \
                   A message sent while the agent starts goes behind the prompts that wait in the queue, unless conversation.interrupt stopped the queue. \
                   attachments are files on the session's machine, each an absolute path of a file that exists. The agent's own CLI takes them its own way: \
                   claude gets the paths in the prompt text, as its own paste does (it reads an image from a path); codex gets an image as a localImage input item and any other file as a path in the text; \
                   pi gets an image as an image on the prompt and any other file as a path in the text. \
                   Fails with kind conflict when the session is in the terminal view. \
                   The call answers once the message is in the agent's input (at once when the agent's thread is still opening and the daemon holds the message), or after 3 seconds. None of these says that the agent read it: watch the conversation's status and items for that. \
                   A message fails when the agent takes nothing of it for 15 seconds (3 minutes while it starts). A short one fits in the input of an agent that stopped reading: it fails when the agent reads nothing and says nothing for 3 minutes, and while an earlier turn runs it waits for the end of that turn. On Windows it stays on working until conversation.interrupt. An unsent message stays in the conversation as an item with not_sent (why, the text and the attachments), \
                   a failure known in time has kind unavailable and names it in detail.not_sent, and the agent's process ends unless an earlier turn still runs. To send it again, pass that item's id in replaces, or drop it with conversation.dismiss; nothing sends it again on its own. \
                   Answers the conversation view without items.",
    };
    type In = ConversationSendIn;
    type Out = ConversationView;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ConversationShellIn {
    /// The session's id, or an active session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The agent, by its name in the session (`claude`, `pi-2`): one of the session's agents that is not closed.
    /// Absent: the calling agent itself, else the session's only agent. A session with several agents fails and lists them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// The same as agent, as older clients name it. Both given and different fails with kind invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub terminal: Option<String>,
    /// The shell command, without the `!` a person types before it in the Reply box.
    #[arg(index = 2)]
    pub command: String,
}

impl Validate for ConversationShellIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.command.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "command is empty"));
        }
        self.agent_name().map(drop)
    }
}

pub struct ConversationShell;

impl Op for ConversationShell {
    const SPEC: Spec = Spec {
        name: "conversation.shell",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Run a shell command in a conversation-view session's checkout, for its agent to see (experimental)",
        guidance: "What a person's `!command` in the Reply box does. The command runs with the login shell in the session's folder on the session's machine, with no input, \
                   and shows in the transcript as a `!` Shell tool item whose output grows as it runs. It starts no turn: the agent sees the command and its output, \
                   cut to 30,000 characters, at the start of the next conversation.send. One command runs at a time per conversation; another is refused with kind conflict. \
                   conversation.interrupt stops a running command before it stops the agent's turn. \
                   Fails with kind conflict when the session is in the terminal view. Answers the conversation view without items.",
    };
    type In = ConversationShellIn;
    type Out = ConversationView;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ConversationAnswerIn {
    /// The session's id, or an active session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The agent, by its name in the session (`claude`, `pi-2`): one of the session's agents that is not closed.
    /// Absent: the calling agent itself, else the session's only agent. A session with several agents fails and lists them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// The same as agent, as older clients name it. Both given and different fails with kind invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub terminal: Option<String>,
    /// The tool call's `request`, from its item.
    #[arg(index = 2)]
    pub request: String,
    /// Let the tool run. Without it the tool is declined.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub allow: bool,
    /// Why it is declined, for the agent to read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub message: Option<String>,
    /// Answers to the agent's questions (claude's AskUserQuestion, codex's request_user_input): by question id, the
    /// picked option labels or typed text, for example '{"Which database?": ["Postgres"]}'. claude's question id is
    /// its text. Answering implies `allow`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long, value_name = "JSON", value_parser = parse_answers)]
    pub answers: Option<BTreeMap<String, Vec<String>>>,
    /// A permission mode the agent takes with the allow, such as acceptEdits for a plan approved with edits accepted.
    /// claude takes it in the answer, an ACP agent right after it; the session keeps it as conversation.mode does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub mode: Option<String>,
}

fn parse_answers(text: &str) -> Result<BTreeMap<String, Vec<String>>, String> {
    serde_json::from_str(text).map_err(|e| format!("answers must be a JSON object of string lists, for example '{{\"q1\": [\"Yes\"]}}': {e}"))
}

impl Validate for ConversationAnswerIn {
    fn validate(&self) -> Result<(), RpcError> {
        self.agent_name().map(drop)
    }
}

pub struct ConversationAnswer;

impl Op for ConversationAnswer {
    const SPEC: Spec = Spec {
        name: "conversation.answer",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Allow or decline a tool call the agent asks about (experimental)",
        guidance: "Answer the approval a tool call item waits on (status asking, with request). allow lets it run; without allow it is declined with message. \
                   Fails with kind not_found when no tool waits on that request. Answers the conversation view without items.",
    };
    type In = ConversationAnswerIn;
    type Out = ConversationView;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ConversationModeIn {
    /// The session's id, or an active session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The agent, by its name in the session (`claude`, `pi-2`): one of the session's agents that is not closed.
    /// Absent: the calling agent itself, else the session's only agent. A session with several agents fails and lists them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// The same as agent, as older clients name it. Both given and different fails with kind invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub terminal: Option<String>,
    /// The permission mode, one of the view's `modes`.
    #[arg(index = 2)]
    pub mode: String,
}

impl Validate for ConversationModeIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.mode.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "mode is empty"));
        }
        self.agent_name().map(drop)
    }
}

pub struct ConversationMode;

impl Op for ConversationMode {
    const SPEC: Spec = Spec {
        name: "conversation.mode",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Set the permission mode of a session's agent (experimental)",
        guidance: "Set the agent's permission mode to one of the conversation view's `modes`. The session keeps it, so a switch to the terminal or back relaunches the agent in it. \
                   claude applies it at once, also mid-turn. codex applies it when its process starts again: an idle one stops now and resumes on the next message, or at once when queued prompts wait; a working one fails with kind conflict, and so does one the daemon still catches up with after a restart. \
                   An agent with no modes (pi) or an unknown mode fails with kind invalid. Answers the conversation view without items.",
    };
    type In = ConversationModeIn;
    type Out = ConversationView;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ConversationModelIn {
    /// The session's id, or an active session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The agent, by its name in the session (`claude`, `pi-2`): one of the session's agents that is not closed.
    /// Absent: the calling agent itself, else the session's only agent. A session with several agents fails and lists them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// The same as agent, as older clients name it. Both given and different fails with kind invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub terminal: Option<String>,
    /// The model, one of the view's `models` values.
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The effort level, one of the chosen model's `efforts`.
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

impl Validate for ConversationModelIn {
    fn validate(&self) -> Result<(), RpcError> {
        let given = |v: &Option<String>| v.as_deref().is_some_and(|v| !v.trim().is_empty());
        if !given(&self.model) && !given(&self.effort) {
            return Err(RpcError::new(ErrorKind::Invalid, "give a model, an effort or both"));
        }
        if self.model.as_deref().is_some_and(|v| v.trim().is_empty()) || self.effort.as_deref().is_some_and(|v| v.trim().is_empty()) {
            return Err(RpcError::new(ErrorKind::Invalid, "model and effort cannot be empty"));
        }
        self.agent_name().map(drop)
    }
}

pub struct ConversationModel;

impl Op for ConversationModel {
    const SPEC: Spec = Spec {
        name: "conversation.model",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Set the model and effort of a session's agent (experimental)",
        guidance: "Set the agent's model, its effort level (thinking level) or both, from the conversation view's `models` and the model's `efforts`. \
                   The session keeps them, so a switch to the terminal or back relaunches the agent with them. \
                   claude applies a model at once, and an effort when its process starts again: an idle one stops now and resumes on the next message, or at once when queued prompts wait; a working one fails with kind conflict, and so does one the daemon still catches up with after a restart. \
                   codex and pi apply both at once. A value the agent does not list fails with kind invalid. Answers the conversation view without items.",
    };
    type In = ConversationModelIn;
    type Out = ConversationView;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ConversationAttachIn {
    /// The session's id, or an active session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The file's name; only its last segment is used.
    #[arg(index = 2)]
    pub name: String,
    /// The file's bytes, base64 (standard alphabet, padded).
    #[arg(long)]
    pub data: String,
    /// The path an earlier call for this session answered: `data` goes on the end of that file. A file over 8 MiB goes
    /// in parts this way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub append: Option<String>,
    /// The file is a tar: unpack it into a folder of the file's name and answer the folder. Give it with the last part.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[arg(long)]
    pub unpack: bool,
    /// The agent the file is for, by its name in the session. The file goes to the session's machine whatever it names; a name that is no agent of the session fails.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
}

impl Validate for ConversationAttachIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.name.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "name is empty"));
        }
        named_agent(self.agent.as_deref(), None).map(drop)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConversationAttached {
    pub session: String,
    pub machine: String,
    /// The file's (with `unpack`, the folder's) absolute path on the session's machine, to give `conversation.send` as
    /// an attachment.
    pub path: String,
    /// The file name it was stored under.
    pub name: String,
    /// The file's size so far (with `unpack`, the tar's).
    pub size: u64,
}

pub struct ConversationAttach;

impl Op for ConversationAttach {
    const SPEC: Spec = Spec {
        name: "conversation.attach",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Put a file on a session's machine to attach to a message (experimental)",
        guidance: "Write the bytes in data (base64) as a new file in the session's attachments folder on the machine that runs the session, and answer its absolute path there. \
                   Give that path to conversation.send as an attachment. The call runs on the session's machine, so a file reaches the agent on any machine. \
                   The file keeps the last segment of name with unsafe characters replaced; an earlier file of that name stays. \
                   One call takes up to 8 MiB: send a larger file (up to 1 GiB) in parts, each after the first with append set to the path the first answered. \
                   A folder goes as a tar of its contents with unpack on the last part: the answer is then the folder, which conversation.send takes too.",
    };
    type In = ConversationAttachIn;
    type Out = ConversationAttached;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ConversationFilesIn {
    /// The session's id, or an active session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// Fuzzy words to match against the paths; empty lists changed files first.
    #[arg(index = 2, default_value = "")]
    #[serde(default)]
    pub query: String,
    /// The most entries to answer (1-200).
    #[arg(long, default_value_t = default_files_limit())]
    #[serde(default = "default_files_limit")]
    pub limit: u32,
    /// The agent the files are for, by its name in the session. The folder listed is the session's whatever it names; a name that is no agent of the session fails.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
}

fn default_files_limit() -> u32 {
    50
}

impl Validate for ConversationFilesIn {
    fn validate(&self) -> Result<(), RpcError> {
        if !(1..=200).contains(&self.limit) {
            return Err(RpcError::new(ErrorKind::Invalid, "limit must be 1-200"));
        }
        named_agent(self.agent.as_deref(), None).map(drop)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ConversationFile {
    /// Relative to the session's folder, `/` separated; a folder ends in `/`.
    pub path: String,
    #[serde(default)]
    pub dir: bool,
    /// git reports changes in it (for a folder: in a file under it).
    #[serde(default)]
    pub changed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConversationFilesOut {
    pub session: String,
    pub machine: String,
    pub files: Vec<ConversationFile>,
    /// More entries matched than `limit`.
    #[serde(default)]
    pub truncated: bool,
}

pub struct ConversationFiles;

impl Op for ConversationFiles {
    const SPEC: Spec = Spec {
        name: "conversation.files",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Find files and folders in a session's folder for an @ mention (experimental)",
        guidance: "List the files and folders under the session's folder on the machine that runs the session, best match first: git's tracked and untracked files (ignored ones left out) in a repository, else a bounded walk that skips hidden folders. \
                   query is fuzzy: its letters in order, with a word start, the file name and a changed file ranking higher. An empty query answers changed files first, then the rest by path. \
                   Paths are relative to the session's folder; a folder ends in /. The composer inserts one as @path.",
    };
    type In = ConversationFilesIn;
    type Out = ConversationFilesOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ConversationHistoryIn {
    /// The session's id, or an active session's name or slug. A chat lists its workspace folder's conversations.
    #[arg(index = 1)]
    pub session: String,
    /// The agent program whose conversations to list (`claude`, `codex`, `pi`, ...). Default: the session's agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// Words that must all appear in a conversation's title, branch or id, any case.
    #[arg(index = 2, default_value = "")]
    #[serde(default)]
    pub query: String,
    /// The most conversations to answer (0-200). 0 reads no history and answers only `listable`.
    #[arg(long, default_value_t = default_history_limit())]
    #[serde(default = "default_history_limit")]
    pub limit: u32,
}

fn default_history_limit() -> u32 {
    50
}

impl Validate for ConversationHistoryIn {
    fn validate(&self) -> Result<(), RpcError> {
        check_history_query(self.agent.as_deref(), self.limit)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ConversationPastIn {
    /// The machine to list on. Default: local, or the workspace's machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub machine: Option<String>,
    /// The repository, by its git remote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub remote: Option<String>,
    /// A folder on that machine. One in a repository with an origin lists that repository's conversations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub path: Option<String>,
    /// An agent workspace, as workspace.list shows its id (`box/workspace/homelab`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub workspace: Option<String>,
    /// The agent whose conversations to list, as session.create takes it. Default: the agent a session created there gets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// Words that must all appear in a conversation's title, branch or id, any case.
    #[arg(index = 1, default_value = "")]
    #[serde(default)]
    pub query: String,
    /// The most conversations to answer (0-200). 0 reads no history and answers only `listable`.
    #[arg(long, default_value_t = default_history_limit())]
    #[serde(default = "default_history_limit")]
    pub limit: u32,
}

impl Validate for ConversationPastIn {
    fn validate(&self) -> Result<(), RpcError> {
        let places = [&self.remote, &self.path, &self.workspace];
        if places.iter().filter(|place| place.is_some()).count() != 1 {
            return Err(RpcError::new(ErrorKind::Invalid, "give one of remote (a repository), path (a folder) or workspace (an agent workspace)"));
        }
        if places.into_iter().flatten().any(|place| place.trim().is_empty()) {
            return Err(RpcError::new(ErrorKind::Invalid, "remote, path and workspace cannot be empty"));
        }
        if let Some(workspace) = &self.workspace {
            crate::agent::workspaces::WorkspaceId::parse(workspace)?;
        }
        check_history_query(self.agent.as_deref(), self.limit)
    }
}

fn check_history_query(agent: Option<&str>, limit: u32) -> Result<(), RpcError> {
    if limit > 200 {
        return Err(RpcError::new(ErrorKind::Invalid, "limit must be 0-200"));
    }
    if agent.is_some_and(|a| a.trim().is_empty()) {
        return Err(RpcError::new(ErrorKind::Invalid, "agent is empty"));
    }
    Ok(())
}

/// One past conversation of an agent, as `conversation.history` and `conversation.past` list it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PastConversation {
    /// The id the agent resumes it by: `session.open <session> agent --resume <id>`, or `session.create --resume <id>`.
    pub id: String,
    /// The title the person gave it, else its first message on one line; empty when neither is known.
    pub title: String,
    /// When the agent last wrote to it, in milliseconds since the epoch.
    pub updated_at: i64,
    /// How many messages the person sent, when the agent's record was small enough to count them all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turns: Option<u32>,
    /// The git branch the agent last recorded for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The folder it ran in, on the session's machine.
    pub folder: String,
    /// The session's agent terminal that runs it now (`claude`, `claude-2`): opening it again would run it twice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<String>,
    /// The core address of that terminal, as `pane.focus {terminal}` takes it. Absent when a conversation view holds it
    /// without a terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_terminal: Option<String>,
    /// The session whose agent runs it now. Only `conversation.past` sets it: `conversation.history` looks at its own session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_session: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConversationHistoryOut {
    pub session: String,
    pub machine: String,
    /// The agent program listed.
    pub agent: String,
    /// The agent programs this machine lists conversations for.
    pub listable: Vec<String>,
    /// Newest first.
    pub conversations: Vec<PastConversation>,
    /// More conversations matched than `limit`.
    #[serde(default)]
    pub truncated: bool,
    /// Why `agent` has no list here (it keeps no history ktrlr can read). Absent when it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsupported: Option<String>,
}

pub struct ConversationHistory;

impl Op for ConversationHistory {
    const SPEC: Spec = Spec {
        name: "conversation.history",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List an agent's past conversations for a session's repo or chat folder (experimental)",
        guidance: "List the conversations an agent program keeps on the machine that runs the session, newest first, from the agent's own records: claude's projects folder, codex's rollouts, pi's sessions. An ACP agent (gemini, copilot, opencode) is listed through its own session/list when its initialize answer offers it and loadSession; the daemon starts the agent briefly to ask, and the rows carry no turns or branch. \
                   For a coding session they are the ones run in any checkout of the same repository on that machine: the session's folder, the folders of its other sessions with the same remote, and every clone, copy or worktree ktrlr made of it (also ones already deleted). For a chat, its workspace folder. \
                   A row has the id, a title (the name the person gave it, else the first message), the last write time, the branch and the count of the person's messages when cheap, and held when an agent terminal of this session runs it now. \
                   Resume one with session.open <session> agent --resume <id> --agent <program>. \
                   An agent whose records ktrlr cannot read, or an ACP agent that lacks session/list or loadSession, answers no rows and says why in unsupported; an ACP agent that fails to start or answer is an error; listable names the programs that work, and limit 0 answers only that.",
    };
    type In = ConversationHistoryIn;
    type Out = ConversationHistoryOut;
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConversationPastOut {
    pub machine: String,
    /// The agent program listed.
    pub agent: String,
    /// The agent programs this machine lists conversations for.
    pub listable: Vec<String>,
    /// Newest first.
    pub conversations: Vec<PastConversation>,
    /// More conversations matched than `limit`.
    #[serde(default)]
    pub truncated: bool,
    /// Why `agent` has no list here (it keeps no history ktrlr can read). Absent when it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsupported: Option<String>,
}

pub struct ConversationPast;

impl Op for ConversationPast {
    const SPEC: Spec = Spec {
        name: "conversation.past",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "List an agent's past conversations for a repository or agent workspace, without a session (experimental)",
        guidance: "List what a new session could resume, before there is one: the rows of conversation.history for a repository (remote, or path for a folder) or an agent workspace (workspace) on one machine, newest first. \
                   A repository lists the conversations run in its main folder, in the folders of its sessions, and in every clone, copy or worktree ktrlr made of it on that machine (also ones already deleted). A workspace lists its folder's. \
                   Without agent it lists the agent a session created there gets: the machine's rules, else its default agent. \
                   held, held_terminal and held_session name the agent, terminal and session that run a conversation now. \
                   Resume one in a new session with session.create --resume <id> and the same remote, path or workspace, and the same agent. \
                   unsupported, listable and limit 0 work as in conversation.history.",
    };
    type In = ConversationPastIn;
    type Out = ConversationPastOut;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ConversationDismissIn {
    /// The session's id, or an active session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The agent, by its name in the session (`claude`, `pi-2`): one of the session's agents that is not closed.
    /// Absent: the calling agent itself, else the session's only agent. A session with several agents fails and lists them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// The same as agent, as older clients name it. Both given and different fails with kind invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub terminal: Option<String>,
    /// The id of an item with `not_sent`.
    #[arg(index = 2)]
    pub item: String,
}

names_agent!(ConversationDismissIn);

impl Validate for ConversationDismissIn {
    fn validate(&self) -> Result<(), RpcError> {
        self.agent_name().map(drop)
    }
}

pub struct ConversationDismiss;

impl Op for ConversationDismiss {
    const SPEC: Spec = Spec {
        name: "conversation.dismiss",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Drop a message that was not sent from the conversation view (experimental)",
        guidance: "Drop an item with not_sent, for a message nobody wants to send again. Its text goes for good. Fails with kind not_found when the conversation holds no such item. \
                   To send the message again instead, call conversation.send with replaces. Answers the conversation view without items.",
    };
    type In = ConversationDismissIn;
    type Out = ConversationView;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ConversationQueueIn {
    /// The session's id, or an active session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The agent, by its name in the session (`claude`, `pi-2`): one of the session's agents that is not closed.
    /// Absent: the calling agent itself, else the session's only agent. A session with several agents fails and lists them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// The same as agent, as older clients name it. Both given and different fails with kind invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub terminal: Option<String>,
    /// The prompt's id, which the client makes up (a UUID): the same id again answers the prompt already queued (a day after it went out, too), and an id that
    /// belongs to another conversation fails with kind conflict.
    #[arg(index = 2)]
    pub id: String,
    /// The message to the agent. May be empty when attachments are given.
    #[arg(index = 3, default_value = "")]
    #[serde(default)]
    pub text: String,
    /// Files to send with the message, as absolute paths on the session's machine (`conversation.attach` puts a file there).
    #[arg(long = "attach")]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
}

names_agent!(ConversationQueueIn);

impl Validate for ConversationQueueIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.id.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "id is empty"));
        }
        if self.text.trim().is_empty() && self.attachments.is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "text is empty"));
        }
        if let Some(path) = self.attachments.iter().find(|p| !absolute_on_any_os(p)) {
            return Err(RpcError::new(ErrorKind::Invalid, format!("attachment {path} is not an absolute path")));
        }
        self.agent_name().map(drop)
    }
}

pub struct ConversationQueue;

impl Op for ConversationQueue {
    const SPEC: Spec = Spec {
        name: "conversation.queue",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Queue a message for the agent to get when its turn ends (experimental)",
        guidance: "Add a prompt at the end of the conversation's queue. The daemon keeps the queue on the session's machine, across restarts, and writes one prompt to the agent each time its turn ends, \
                   in order, through the same path as conversation.send (so a prompt the agent never takes goes to not_sent). \
                   When the agent is idle and its process runs, the first prompt in the queue goes at once; otherwise the prompt waits. A stopped turn (conversation.interrupt) keeps the queue: it goes on at the next turn that ends by itself. \
                   id is the client's own: the same id again answers the same queue and adds nothing, so a retry is safe, also after the prompt went out (the daemon remembers it for a day). An id that belongs to another conversation fails with kind conflict. \
                   The view's queue lists the prompts that wait, and conversation.changed carries it. Answers the conversation view without items.",
    };
    type In = ConversationQueueIn;
    type Out = ConversationView;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ConversationQueueMoveIn {
    /// The session's id, or an active session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The agent, by its name in the session (`claude`, `pi-2`): one of the session's agents that is not closed.
    /// Absent: the calling agent itself, else the session's only agent. A session with several agents fails and lists them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// The same as agent, as older clients name it. Both given and different fails with kind invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub terminal: Option<String>,
    /// The ids of the waiting prompts in the order they should go out. An id that does not wait or repeats is ignored; a waiting prompt it omits follows the listed ones in its current order.
    #[arg(index = 2, required = true, num_args = 1..)]
    pub ids: Vec<String>,
}

names_agent!(ConversationQueueMoveIn);

impl Validate for ConversationQueueMoveIn {
    fn validate(&self) -> Result<(), RpcError> {
        self.agent_name().map(drop)
    }
}

pub struct ConversationQueueMove;

impl Op for ConversationQueueMove {
    const SPEC: Spec = Spec {
        name: "conversation.queue_move",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Reorder the messages queued for an agent (experimental)",
        guidance: "Give the waiting prompts of the conversation's queue a new order. ids lists the prompts in the new order. An id that does not wait (a prompt that went out already) or that repeats is ignored, and a waiting prompt ids omits follows the listed ones in its current order, so a stale list never fails. Answers the conversation view without items.",
    };
    type In = ConversationQueueMoveIn;
    type Out = ConversationView;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ConversationQueueItemIn {
    /// The session's id, or an active session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The agent, by its name in the session (`claude`, `pi-2`): one of the session's agents that is not closed.
    /// Absent: the calling agent itself, else the session's only agent. A session with several agents fails and lists them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// The same as agent, as older clients name it. Both given and different fails with kind invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub terminal: Option<String>,
    /// The id of a waiting prompt.
    #[arg(index = 2)]
    pub id: String,
}

names_agent!(ConversationQueueItemIn);

impl Validate for ConversationQueueItemIn {
    fn validate(&self) -> Result<(), RpcError> {
        self.agent_name().map(drop)
    }
}

/// The conversation view without items, and the prompt `conversation.queue_remove` took out of the queue.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConversationQueueRemoved {
    #[serde(flatten)]
    pub view: ConversationView,
    pub removed: QueuedMessage,
}

pub struct ConversationQueueRemove;

impl Op for ConversationQueueRemove {
    const SPEC: Spec = Spec {
        name: "conversation.queue_remove",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Take a queued message back out of the queue (experimental)",
        guidance: "Delete a waiting prompt from the conversation's queue and answer it in removed (its text and attachments), so a client can put it back in the composer to edit. \
                   Fails with kind not_found when the conversation has no waiting prompt of that id (it went out already, or it was removed). Answers the conversation view without items, and removed.",
    };
    type In = ConversationQueueItemIn;
    type Out = ConversationQueueRemoved;
}

pub struct ConversationQueueSend;

impl Op for ConversationQueueSend {
    const SPEC: Spec = Spec {
        name: "conversation.queue_send",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Send a queued message now, without waiting for the turn to end (experimental)",
        guidance: "Write one waiting prompt to the agent now, whatever its place in the queue and whether a turn runs, through the same path as conversation.send (a message sent while the agent works joins its turn). \
                   The other prompts keep their places. For an agent with no steer (the view's steer is after_turn) while a turn runs, the prompt does not go now: it moves to the front of the queue and goes when the turn ends. Fails with kind not_found when the conversation has no waiting prompt of that id, and as conversation.send fails when the agent does not take it. Answers the conversation view without items.",
    };
    type In = ConversationQueueItemIn;
    type Out = ConversationView;
}

pub struct ConversationInterrupt;

impl Op for ConversationInterrupt {
    const SPEC: Spec = Spec {
        name: "conversation.interrupt",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Stop the agent's current turn in the conversation view (experimental)",
        guidance: "Ask the agent to stop its turn; the process keeps the conversation. An agent that does not take the stop in 3 seconds, or does not end its turn in 10, has its process ended: \
                   the conversation stays, and the next message starts the agent again where it left off. The call answers at once, with activity Stopping until the turn ends. A running conversation.shell command is stopped instead, and the turn keeps going. \
                   A message pi has not read yet leaves the transcript and goes first in the view's queue. A text pi gives back that Ktrlr did not send shows as not sent. \
                   A message that waits for Gemini, Copilot or OpenCode to be ready goes back to the front of the queue too. \
                   Does nothing when neither runs. Answers the conversation view without items.",
    };
    type In = ConversationRef;
    type Out = ConversationView;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ConversationImageIn {
    /// The session's id, or an active session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The agent, by its name in the session (`claude`, `pi-2`): one of the session's agents that is not closed.
    /// Absent: the calling agent itself, else the session's only agent. A session with several agents fails and lists them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// The same as agent, as older clients name it. Both given and different fails with kind invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub terminal: Option<String>,
    /// The image's id, from an item's `images`.
    #[arg(index = 2)]
    pub image: String,
}

impl Validate for ConversationImageIn {
    fn validate(&self) -> Result<(), RpcError> {
        self.agent_name().map(drop)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConversationImage {
    pub session: String,
    pub machine: String,
    pub image: String,
    pub media_type: String,
    /// The image's bytes, base64.
    pub data: String,
}

pub struct ConversationImageShow;

impl Op for ConversationImageShow {
    const SPEC: Spec = Spec {
        name: "conversation.image",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Read an image of a session's conversation (experimental)",
        guidance: "Answer the bytes (base64) and media type of an image an item of conversation.show names in its images: one the person attached or a tool answered. \
                   The daemon of the session's machine reads it, from the agent's own record or the file the agent named. \
                   Fails with kind not_found when the conversation holds no such image or its file is gone.",
    };
    type In = ConversationImageIn;
    type Out = ConversationImage;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ConversationTaskIn {
    /// The session's id, or an active session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The agent, by its name in the session (`claude`, `pi-2`): one of the session's agents that is not closed.
    /// Absent: the calling agent itself, else the session's only agent. A session with several agents fails and lists them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// The same as agent, as older clients name it. Both given and different fails with kind invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub terminal: Option<String>,
    /// The id of the tool call that started the background task: an item whose `tool.background` is set.
    #[arg(index = 2)]
    pub call: String,
}

impl Validate for ConversationTaskIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.call.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "call is empty"));
        }
        self.agent_name().map(drop)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConversationTaskOutput {
    pub session: String,
    pub machine: String,
    pub call: String,
    /// The output's last lines, terminal escapes taken out.
    pub output: String,
    /// The output file's size in bytes.
    pub bytes: u64,
    /// `output` is not the whole output.
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
    /// Web addresses the output printed (`http://127.0.0.1:8765/`), first seen first. A bare loopback address with a
    /// port (`localhost:5173`) is answered with `http://` in front.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub urls: Vec<String>,
}

pub struct ConversationTaskOutputShow;

impl Op for ConversationTaskOutputShow {
    const SPEC: Spec = Spec {
        name: "conversation.task_output",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Read the output of a shell an agent runs in the background (experimental)",
        guidance: "Answer the last lines of what a background shell or monitor printed, and the web addresses it printed, for the call that started it: an item of conversation.show with tool.background. \
                   The daemon of the session's machine reads the file the agent writes the output to, so it answers after the task ended too, while the file is there. \
                   Fails with kind not_found when the conversation has no such call, the call started no background task, or its output file is gone.",
    };
    type In = ConversationTaskIn;
    type Out = ConversationTaskOutput;
}

pub struct ConversationTaskStop;

impl Op for ConversationTaskStop {
    const SPEC: Spec = Spec {
        name: "conversation.task_stop",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Stop a shell an agent runs in the background (experimental)",
        guidance: "Ask the agent to stop the background shell or monitor that a call started; the agent's turn, if one runs, keeps going. \
                   The call's tool.background turns stopped when the agent reports it. Does nothing when the task already ended. \
                   Fails with kind not_found for a call that started no background task, and kind invalid when the agent's process is not running or the agent cannot stop one: claude can, and pi can when the extension that runs the shell has a stop command. \
                   Answers the conversation view without items.",
    };
    type In = ConversationTaskIn;
    type Out = ConversationView;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ConversationSubagentStopIn {
    /// The session's id, or an active session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The agent, by its name in the session (`claude`, `pi-2`): one of the session's agents that is not closed.
    /// Absent: the calling agent itself, else the session's only agent. A session with several agents fails and lists them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// The same as agent, as older clients name it. Both given and different fails with kind invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub terminal: Option<String>,
    /// The id of the tool call that started the subagent: an item whose `tool.subagents` lists it.
    #[arg(index = 2)]
    pub call: String,
    /// The subagent's id in that call. Absent: every subagent of the call that is still queued or running and can be stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(index = 3)]
    pub subagent: Option<String>,
}

impl Validate for ConversationSubagentStopIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.call.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "call is empty"));
        }
        if self.subagent.as_ref().is_some_and(|id| id.trim().is_empty()) {
            return Err(RpcError::new(ErrorKind::Invalid, "subagent is empty: leave it out to stop every subagent of the call"));
        }
        self.agent_name().map(drop)
    }
}

pub struct ConversationSubagentStop;

impl Op for ConversationSubagentStop {
    const SPEC: Spec = Spec {
        name: "conversation.subagent_stop",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Stop one subagent of a call, or all of them (experimental)",
        guidance: "Stop the subagent `subagent` that a call started, or without it every subagent of the call that is still queued or running and can be stopped. The other subagents, the agent's turn and the queue go on. \
                   The call's tool.subagents row turns stopped when the agent reports it, up to a few seconds later. Does nothing when the subagent already ended or a stop of it was sent less than 15 seconds ago: after that, a call asks again. \
                   Fails with kind not_found for a call or a subagent the conversation does not have, and kind invalid with the reason when it cannot be stopped: tool.subagents says so before, in can_stop and stop_note. \
                   Only pi's subagent extensions can so far. pi tells its model when a background run was stopped, which starts a turn when none runs. \
                   Answers the conversation view without items.",
    };
    type In = ConversationSubagentStopIn;
    type Out = ConversationView;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ConversationSubagentShowIn {
    /// The session's id, or an active session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The agent, by its name in the session (`claude`, `pi-2`): one of the session's agents that is not closed.
    /// Absent: the calling agent itself, else the session's only agent. A session with several agents fails and lists them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// The same as agent, as older clients name it. Both given and different fails with kind invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub terminal: Option<String>,
    /// The id of the tool call that started the subagent: an item whose `tool.subagents` lists it.
    #[arg(index = 2)]
    pub call: String,
    /// The subagent's id in that call.
    #[arg(index = 3)]
    pub subagent: String,
    /// The most items to answer, the newest ones (1-500).
    #[arg(long, default_value_t = default_subagent_limit())]
    #[serde(default = "default_subagent_limit")]
    pub limit: u32,
}

fn default_subagent_limit() -> u32 {
    100
}

impl Validate for ConversationSubagentShowIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.call.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "call is empty"));
        }
        if self.subagent.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "subagent is empty"));
        }
        if !(1..=500).contains(&self.limit) {
            return Err(RpcError::new(ErrorKind::Invalid, "limit must be 1-500"));
        }
        self.agent_name().map(drop)
    }
}

/// What a subagent said and did.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConversationSubagent {
    pub session: String,
    pub machine: String,
    pub call: String,
    pub subagent: String,
    pub status: SubagentStatus,
    /// Its messages and tool calls, oldest first. An id is unique in this list only: a forked subagent repeats ids of the
    /// conversation that started it. Empty while a subagent at work has written nothing yet.
    pub items: Vec<Item>,
    /// Older items are left out.
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
}

pub struct ConversationSubagentShow;

impl Op for ConversationSubagentShow {
    const SPEC: Spec = Spec {
        name: "conversation.subagent_show",
        effect: Effect::Read,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Read what one subagent of a call said and did (experimental)",
        guidance: "Answer the newest messages and tool calls of the subagent `subagent` that a call started, while it runs and after it ended. The daemon of the session's machine reads the subagent's own session file and sends the agent nothing, so it works without the agent's process too. \
                   A subagent at work shows its last finished message and the tool it runs, not text as it streams. Images are not available. No event says that a transcript grew: call it again, and stop when status is neither queued nor running. \
                   Only pi's subagent extensions have such files so far: tool.subagents says so in has_transcript. \
                   Fails with kind not_found for a call or a subagent the conversation does not have, or when no transcript of an ended one is found, kind invalid when the file is not one ktrlr opens, such as one outside pi's sessions folder, and kind conflict while the daemon still catches up with the agent.",
    };
    type In = ConversationSubagentShowIn;
    type Out = ConversationSubagent;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ConversationCloseIn {
    /// The session's id, or an active session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The agent's name (`pi-2`), as agent takes it. Older clients send it as terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(index = 2)]
    pub terminal: Option<String>,
    /// The agent to end, by its name in the session: one of the session's agents that is not closed. Absent: the calling
    /// agent itself, else the session's only agent. A session with several agents fails and lists them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
}

names_agent!(ConversationCloseIn);

impl Validate for ConversationCloseIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.terminal.as_deref().is_some_and(|t| t.trim().is_empty()) {
            return Err(RpcError::new(ErrorKind::Invalid, "terminal is empty"));
        }
        self.agent_name().map(drop)
    }
}

pub struct ConversationClose;

impl Op for ConversationClose {
    const SPEC: Spec = Spec {
        name: "conversation.close",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Close one agent of a session (experimental)",
        guidance: "Close one agent of the session: its structured process stops and its terminal closes when it runs. The session's other agents keep running. \
                   The agent's row stays, marked closed, so opening its program again with session.open resumes its conversation, and the agent's own record of the conversation stays on disk. \
                   A chat whose last agent closes stops; a coding session keeps its shells and stays active. \
                   Answers the conversation view of the closed agent.",
    };
    type In = ConversationCloseIn;
    type Out = ConversationView;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ConversationNewIn {
    /// The session's id, or an active session's name or slug.
    #[arg(index = 1)]
    pub session: String,
    /// The agent, by its name in the session (`claude`, `pi-2`): one of the session's agents that is not closed.
    /// Absent: the calling agent itself, else the session's only agent. A session with several agents fails and lists them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub agent: Option<String>,
    /// The same as agent, as older clients name it. Both given and different fails with kind invalid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub terminal: Option<String>,
    /// Start it although the agent is working: its turn is cut off.
    #[serde(default, skip_serializing_if = "is_false")]
    #[arg(long)]
    pub force: bool,
}

impl Validate for ConversationNewIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.terminal.as_deref().is_some_and(|t| t.trim().is_empty()) {
            return Err(RpcError::new(ErrorKind::Invalid, "terminal is empty"));
        }
        self.agent_name().map(drop)
    }
}

names_agent!(
    ConversationViewIn,
    ConversationSendIn,
    ConversationShellIn,
    ConversationAnswerIn,
    ConversationModeIn,
    ConversationModelIn,
    ConversationImageIn,
    ConversationTaskIn,
    ConversationSubagentStopIn,
    ConversationSubagentShowIn,
    ConversationNewIn
);

pub struct ConversationNew;

impl Op for ConversationNew {
    const SPEC: Spec = Spec {
        name: "conversation.new",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Start a new conversation in an agent's place (experimental)",
        guidance: "Start a new conversation for one of the session's agents, in the same place: the same tab, name and view. \
                   The agent's process ends and starts again on the new conversation; the agent's own record of the old one stays on disk. \
                   claude and pi get a new id from ktrlr; codex and ACP agents name the new one themselves. \
                   An agent that is working fails with kind conflict unless force is set. A stopped session or chat only forgets its conversation: \
                   its next start begins the new one. Answers the conversation view.",
    };
    type In = ConversationNewIn;
    type Out = ConversationView;
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, Args)]
pub struct ConversationAdoptIn {
    /// The conversation id the agent now runs, as the agent names it.
    #[arg(index = 1)]
    pub id: String,
    /// The calling agent's terminal, as core names it (`HC_TERMINAL_ID`, which ktrl fills in).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[arg(long)]
    pub terminal: Option<String>,
}

impl Validate for ConversationAdoptIn {
    fn validate(&self) -> Result<(), RpcError> {
        if self.id.trim().is_empty() {
            return Err(RpcError::new(ErrorKind::Invalid, "id is empty"));
        }
        if self.terminal.as_deref().is_none_or(|t| t.trim().is_empty()) {
            return Err(RpcError::new(ErrorKind::Invalid, "terminal is missing").hint("run it in the agent's terminal, where HC_TERMINAL_ID is set"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ConversationAdoptOut {
    pub session: String,
    /// The agent terminal's name in the session (`claude`, `claude-2`).
    pub terminal: String,
    /// The conversation id the agent's place now holds.
    pub agent_session_id: String,
}

pub struct ConversationAdopt;

impl Op for ConversationAdopt {
    const SPEC: Spec = Spec {
        name: "conversation.adopt",
        effect: Effect::Write,
        layer: Layer::Agent,
        toolset: TOOLSET,
        summary: "Tell ktrlr the conversation an agent terminal moved to (experimental)",
        guidance: "Records that the calling agent terminal now runs conversation id, as after /clear or /resume in the terminal, so its next start, reopen and view switch continue that one. \
                   ktrlr's claude and pi terminals call it on each session start (`ktrl hook claude-session-start`, `ktrl hook pi-session-start`); it is rarely called by hand. \
                   The caller is the session whose KTRLR_SESSION the connection sent in hello (KTRLR_TOKEN is not needed: an agent terminal opened on a running session has none), and terminal is one of its agent terminals. \
                   Fails with kind invalid without a caller, and with kind not_found when the terminal is not one of the caller's running agent terminals. \
                   It always acts on the daemon the caller is connected to and is never forwarded to another machine.",
    };
    type In = ConversationAdoptIn;
    type Out = ConversationAdoptOut;
}

#[cfg(test)]
mod tests {
    use serde::de::DeserializeOwned;
    use serde_json::json;

    use super::*;

    fn valid<T: DeserializeOwned + Validate>(input: Value) -> Result<(), String> {
        serde_json::from_value::<T>(input).unwrap().validate().map_err(|e| e.message)
    }

    #[test]
    fn agent_and_its_old_name_terminal_name_one_agent_and_two_different_names_fail() {
        assert_eq!(named_agent(Some("pi"), None).unwrap(), Some("pi"));
        assert_eq!(named_agent(None, Some("pi")).unwrap(), Some("pi"));
        assert_eq!(named_agent(Some("pi"), Some("pi")).unwrap(), Some("pi"));
        assert_eq!(named_agent(None, None).unwrap(), None);
        assert_eq!(named_agent(Some("pi"), Some("claude")).unwrap_err().kind(), ErrorKind::Invalid);
        assert_eq!(named_agent(Some(" "), None).unwrap_err().message, "agent is empty");
        assert_eq!(valid::<ConversationSendIn>(json!({"session": "s", "text": "hi", "agent": "pi-2"})), Ok(()));
        assert_eq!(valid::<ConversationSendIn>(json!({"session": "s", "text": "hi", "agent": "pi-2", "terminal": "pi-2"})), Ok(()));
        assert!(valid::<ConversationSendIn>(json!({"session": "s", "text": "hi", "agent": "pi-2", "terminal": "pi-3"})).unwrap_err().contains("differ"));
        assert_eq!(valid::<ConversationCloseIn>(json!({"session": "s", "agent": "pi-2"})), Ok(()));
        assert_eq!(valid::<ConversationCloseIn>(json!({"session": "s"})), Ok(()), "no name: the calling agent or the only agent");
        assert_eq!(valid::<ConversationRef>(json!({"session": "s", "agent": "claude"})), Ok(()));
        assert_eq!(valid::<ConversationFilesIn>(json!({"session": "s", "agent": " "})), Err("agent is empty".into()));
    }

    #[test]
    fn an_agent_view_has_its_words() {
        assert_eq!((AgentView::Terminal.as_str(), AgentView::Conversation.as_str()), ("terminal", "conversation"));
    }

    #[test]
    fn a_conversation_status_reads_as_an_agent_terminals_status() {
        use ConversationStatus::*;
        let words: Vec<_> = [Stopped, Starting, Idle, Working, Blocked].into_iter().map(ConversationStatus::session_status).collect();
        assert_eq!(words, [None, Some("working"), Some("idle"), Some("working"), Some("blocked")]);
    }

    #[test]
    fn answers_parse_as_lists_by_question_and_anything_else_is_refused() {
        assert_eq!(parse_answers(r#"{"Which?": ["A", "B"]}"#), Ok(BTreeMap::from([("Which?".to_owned(), vec!["A".to_owned(), "B".to_owned()])])));
        assert!(parse_answers(r#"{"Which?": "A"}"#).unwrap_err().contains("JSON object of string lists"));
    }

    #[test]
    fn inputs_are_refused_before_any_work() {
        assert_eq!(valid::<ConversationViewIn>(json!({"session": "s", "view": "terminal", "send": "/login"})), Ok(()));
        assert_eq!(valid::<ConversationViewIn>(json!({"session": "s", "view": "conversation"})), Ok(()));
        assert_eq!(valid::<ConversationViewIn>(json!({"session": "s", "view": "conversation", "send": "/login"})), Err("send goes with view terminal".into()));

        assert_eq!(valid::<ConversationNewIn>(json!({"session": "s", "terminal": "pi-2", "force": true})), Ok(()));
        assert_eq!(valid::<ConversationNewIn>(json!({"session": "s"})), Ok(()));
        assert_eq!(valid::<ConversationAdoptIn>(json!({"id": "c-2", "terminal": "t1"})), Ok(()));
        assert_eq!(valid::<ConversationAdoptIn>(json!({"id": " ", "terminal": "t1"})), Err("id is empty".into()));
        assert_eq!(valid::<ConversationAdoptIn>(json!({"id": "c-2"})), Err("terminal is missing".into()));
        assert_eq!(valid::<ConversationAdoptIn>(json!({"id": "c-2", "terminal": ""})), Err("terminal is missing".into()));
        assert_eq!(valid::<ConversationNewIn>(json!({"session": "s", "terminal": " "})), Err("terminal is empty".into()));
        assert_eq!(valid::<ConversationSendIn>(json!({"session": "s", "text": "hi"})), Ok(()));
        assert_eq!(valid::<ConversationShellIn>(json!({"session": "s", "command": "git status"})), Ok(()));
        assert_eq!(valid::<ConversationShellIn>(json!({"session": "s", "command": "  "})), Err("command is empty".into()));
        assert_eq!(valid::<ConversationSendIn>(json!({"session": "s", "attachments": ["/tmp/a.png"]})), Ok(()));
        assert_eq!(valid::<ConversationSendIn>(json!({"session": "s", "text": " "})), Err("text is empty".into()));
        assert_eq!(valid::<ConversationSendIn>(json!({"session": "s", "text": "hi", "attachments": ["a.png"]})), Err("attachment a.png is not an absolute path".into()));
        assert_eq!(valid::<ConversationSendIn>(json!({"session": "s", "attachments": ["C:\\shots\\a.png", "\\\\box\\share\\b.png"]})), Ok(()));
        assert_eq!(valid::<ConversationSendIn>(json!({"session": "s", "attachments": ["C:a.png"]})), Err("attachment C:a.png is not an absolute path".into()));

        assert_eq!(valid::<ConversationModeIn>(json!({"session": "s", "mode": "plan"})), Ok(()));
        assert_eq!(valid::<ConversationModeIn>(json!({"session": "s", "mode": " "})), Err("mode is empty".into()));

        assert_eq!(valid::<ConversationModelIn>(json!({"session": "s", "model": "opus"})), Ok(()));
        assert_eq!(valid::<ConversationModelIn>(json!({"session": "s", "effort": "high"})), Ok(()));
        assert_eq!(valid::<ConversationModelIn>(json!({"session": "s", "model": "opus", "effort": "high"})), Ok(()));
        assert_eq!(valid::<ConversationModelIn>(json!({"session": "s"})), Err("give a model, an effort or both".into()));
        assert_eq!(valid::<ConversationModelIn>(json!({"session": "s", "model": "opus", "effort": " "})), Err("model and effort cannot be empty".into()));
        assert_eq!(valid::<ConversationModelIn>(json!({"session": "s", "model": " ", "effort": "high"})), Err("model and effort cannot be empty".into()));

        assert_eq!(valid::<ConversationAttachIn>(json!({"session": "s", "name": "a.png", "data": ""})), Ok(()));
        assert_eq!(valid::<ConversationAttachIn>(json!({"session": "s", "name": " ", "data": ""})), Err("name is empty".into()));

        assert_eq!(valid::<ConversationFilesIn>(json!({"session": "s", "limit": 200})), Ok(()));
        assert_eq!(valid::<ConversationFilesIn>(json!({"session": "s", "limit": 0})), Err("limit must be 1-200".into()));

        assert_eq!(valid::<ConversationCloseIn>(json!({"session": "s", "terminal": "pi-2"})), Ok(()));
        assert_eq!(valid::<ConversationCloseIn>(json!({"session": "s", "terminal": " "})), Err("terminal is empty".into()));
    }
}
