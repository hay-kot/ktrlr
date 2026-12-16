//! The conversation view (experimental): a session's agent run through its CLI's structured mode, so a client draws
//! messages, tool calls and approvals instead of a terminal (`.hive/design-docs/2026-12-07-rich-chat-view.md`).
//!
//! One process holds a conversation at a time. `conversation.switch` hands it over: to the conversation view it closes
//! the agent terminal and starts the structured process with `--resume`, idle until a send; back to the terminal it ends
//! that process and starts the agent terminal with its resume line. The agent's own transcript on disk is the record,
//! so a daemon restart loses nothing: the next send resumes.
//!
//! The process is a pipe child of this daemon, on the session's machine, like the session's terminals belong to that
//! machine's core. Each CLI has an adapter: claude (`claude.rs`), codex (`codex.rs`, coding sessions only: a chat's
//! workspace command is a template codex has no resume form for) and pi (`pi.rs`).

pub(crate) mod acp;
pub(crate) mod acp_list;
pub(crate) mod adapter;
pub(crate) mod attachments;
pub(crate) mod claude;
pub(crate) mod codex;
pub(crate) mod files;
pub(crate) mod group;
pub(crate) mod handoff;
pub(crate) mod history;
pub(crate) mod host;
pub(crate) mod images;
pub(crate) mod pi;
pub(crate) mod read;
pub(crate) mod rollout;
pub(crate) mod shell;
pub(crate) mod skills;
pub(crate) mod store;
pub(crate) mod swap;
pub(crate) mod task_output;
pub(crate) mod write;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use store::{HistoryMeta, TranscriptStore};

use core_client::types::{Labels, Terminal};
use ktrlr_ops::agent::conversation::{
    AgentView, CONVERSATIONS_PROP, CommandChoice, ContextUse, ConversationAdopt, ConversationAdoptIn, ConversationAdoptOut, ConversationAnswer, ConversationAnswerIn, ConversationAttach,
    ConversationAttachIn, ConversationAttached, ConversationClose, ConversationCloseIn, ConversationFiles, ConversationFilesIn, ConversationFilesOut, ConversationImage, ConversationImageIn,
    ConversationImageShow, ConversationInterrupt, ConversationMode, ConversationModeIn, ConversationModel, ConversationModelIn, ConversationNew, ConversationNewIn, ConversationSend,
    ConversationSendIn, ConversationShell, ConversationShow, ConversationStatus, ConversationSwitch, ConversationTaskIn, ConversationTaskOutput, ConversationTaskOutputShow, ConversationTaskStop,
    ConversationView, ConversationViewIn, EFFORT_PROP, EventKind, HarnessEvent, Item, ItemKind, MODE_PROP, MODEL_PROP, ModeInfo, ModelChoice, ToolStatus, VIEW_PROP,
};
use ktrlr_ops::core::terminals::{SendText, SentOut};
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use serde_json::{Map, Value, json};
use sessions::view::{
    AGENT_ADAPTER_LABEL, AGENT_COMMAND_LABEL, AGENT_DRIVER_LABEL, AGENT_SESSION_LABEL, AGENT_SLOT_LABEL, AGENT_VARIANT_LABEL, AGENT_WRAPPER_LABEL, ENDING_VIEW_LABEL, EXTRA_AGENT_SLOT,
    MAIN_AGENT_SLOT, Role, TERMINAL_LABEL,
};
use sessions::{Identity, Kind, Session, State as SessionState};

use self::adapter::{AgentAdapter, Fold};
use self::attachments::Attachments;
use crate::agent_sessions::{self, agent_name, publish, resolve, run_spec, update_record};
use crate::{Caller, Inner, Router, State, lock};
// The lines built here run in the login shell, as a profile's line does (`agent_sessions::command_argv`): PowerShell on
// Windows, so they quote the same way. Model ids carry brackets (`claude-opus-4-8[1m]`), which a shell reads as a glob.
use crate::rules::shell_word;
use ::workspaces::driver::{self, Driver, IdSource, InTerminal, Launch, cut_words, shell_word_ranges};

/// How often a growing text item goes out while it streams. A turn streams hundreds of deltas; clients only need to keep up with reading.
const STREAM_PUBLISH: Duration = Duration::from_millis(50);
/// How much of the process's stderr a failure keeps for its notice.
const STDERR_TAIL: usize = 2048;

/// A conversation's items in order, with an index by id.
#[derive(Default, Clone)]
pub(crate) struct Transcript {
    pub(crate) items: Vec<Item>,
    index: HashMap<String, usize>,
    pub(crate) images: images::Images,
    /// `restart` emptied it since the runtime last looked: clients must drop the items they hold.
    restarted: bool,
}

impl Transcript {
    /// Empties the conversation for the agent's own record of it, which replaces what this daemon held.
    pub(crate) fn restart(&mut self) {
        *self = Transcript { restarted: true, ..Transcript::default() };
    }

    /// The item with `id`, made by `new` and appended when there is none.
    pub(crate) fn entry(&mut self, id: &str, new: impl FnOnce() -> Item) -> &mut Item {
        let at = match self.index.get(id) {
            Some(at) => *at,
            None => {
                self.items.push(new());
                self.index.insert(id.to_owned(), self.items.len() - 1);
                self.items.len() - 1
            }
        };
        &mut self.items[at]
    }

    pub(crate) fn get(&self, id: &str) -> Option<&Item> {
        self.index.get(id).map(|at| &self.items[*at])
    }

    pub(crate) fn get_mut(&mut self, id: &str) -> Option<&mut Item> {
        self.index.get(id).map(|at| &mut self.items[*at])
    }

    fn retain(&mut self, keep: impl FnMut(&Item) -> bool) {
        self.items.retain(keep);
        self.index = self.items.iter().enumerate().map(|(at, item)| (item.id.clone(), at)).collect();
    }
}

/// What one record asks of the runtime besides changing items.
#[derive(Debug, PartialEq)]
pub(crate) enum Signal {
    None,
    /// A turn ended.
    TurnDone {
        error: Option<String>,
    },
    /// A turn began: one a send started, or one the agent started itself, as claude does when an `asyncRewake` Stop
    /// hook exits 2 after the turn ended.
    TurnBegan,
    /// A tool waits for an answer: (request id, tool item id).
    Asking {
        request: String,
        tool: String,
    },
    /// The conversation's id, as the agent reports it. codex picks it, so it can differ from the session's.
    SessionId(String),
}

/// What a running agent said about its model and effort in one record. Each fold fills it; `apply` takes it.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct ModelNews {
    /// The models the agent offers.
    pub(crate) models: Option<Vec<ModelChoice>>,
    /// The slash commands and skills the agent offers.
    pub(crate) commands: Option<Vec<CommandChoice>>,
    /// The permission modes the agent offers, for an agent that names its own (ACP).
    pub(crate) modes: Option<Vec<ModeInfo>>,
    /// The model and effort the agent runs with.
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
    /// The permission mode the agent says it is in.
    pub(crate) mode: Option<String>,
    /// A mode or model change the agent refused, with what it said.
    pub(crate) refused: Option<(Refused, String)>,
    /// The tokens in the context as of the agent's last model call, and its model's context window.
    pub(crate) context_used: Option<u64>,
    pub(crate) context_window: Option<u64>,
    /// The agent emptied its context (`/clear`), so the tokens it last reported no longer hold.
    pub(crate) context_cleared: bool,
    /// The conversation the agent now runs, when it moved to another one (claude's first turn after `/clear`).
    pub(crate) conversation: Option<String>,
}

/// What an agent refused to change while it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    Mode,
    Model,
}

/// The CLIs with a structured mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Agent {
    Claude,
    Codex,
    Pi,
    /// An agent without a native adapter that speaks ACP.
    Acp(&'static acp::Program),
}

impl Agent {
    fn as_str(self) -> &'static str {
        self.adapter().name()
    }

    /// The adapter of the agent a stored identity names, if it has one.
    pub(crate) fn stored(identity: Option<&Identity>) -> Option<Agent> {
        let identity = identity?;
        Self::named(identity.adapter.as_deref().unwrap_or(&identity.driver))
    }

    /// The one place that picks an agent's behaviour by variant.
    pub(crate) fn adapter(self) -> &'static dyn AgentAdapter {
        match self {
            Agent::Claude => &claude::Adapter,
            Agent::Codex => &codex::Adapter,
            Agent::Pi => &pi::Adapter,
            Agent::Acp(program) => program,
        }
    }
}

/// What a session asks of its agent at launch, from its props.
#[derive(Default)]
pub(crate) struct Settings<'a> {
    mode: Option<&'a str>,
    model: Option<&'a str>,
    effort: Option<&'a str>,
}

fn settings_of(session: &Session) -> Settings<'_> {
    let prop = |key: &str| session.props.get(key).and_then(Value::as_str);
    Settings { mode: prop(MODE_PROP), model: prop(MODEL_PROP), effort: prop(EFFORT_PROP) }
}

/// The session's permission mode, as the last switch or `conversation.mode` set it.
fn mode_of(session: &Session) -> Option<&str> {
    session.props.get(MODE_PROP).and_then(Value::as_str)
}

/// What the agent's own record of conversation `id` was last set to. A name the cached `models` know by another name
/// comes back as their `value`.
fn history_of(inner: &Inner, session: &Session, agent: Agent, id: &str, models: &[ModelChoice]) -> HistoryMeta {
    let Some(store) = agent.adapter().store(inner) else { return HistoryMeta::default() };
    let history = store.history(&session.path, id);
    HistoryMeta { model: history.model.map(|m| canonical_model(models, &m)), ..history }
}

fn canonical_model(models: &[ModelChoice], name: &str) -> String {
    models.iter().find(|m| m.value == name || m.resolved.as_deref() == Some(name)).map_or_else(|| name.to_owned(), |m| m.value.clone())
}

/// The value of the first of `names` a command line gives (`--flag v` or `--flag=v`), quotes trimmed.
fn flag_value(command: &str, names: &[&str]) -> Option<String> {
    let words: Vec<&str> = command.split_whitespace().collect();
    words.iter().enumerate().find_map(|(i, word)| {
        let value = match names.iter().find_map(|n| word.strip_prefix(n).and_then(|rest| rest.strip_prefix('='))) {
            Some(value) => value,
            None if names.contains(word) => words.get(i + 1)?,
            None => return None,
        };
        Some(value.trim_matches(['\'', '"']).to_owned())
    })
}

/// `line` with each flag in `set` given its value: the flag and its aliases come out of the line first, then
/// `flag value` goes on the end. A flag with no value stays as the line has it.
fn with_flag_values(line: &str, set: &[(&str, &[&str], Option<&str>)]) -> String {
    let mut line = line.to_owned();
    for (flag, aliases, value) in set {
        let Some(value) = value else { continue };
        line = without_flags(&line, aliases, &[]);
        line.push_str(&format!(" {flag} {}", shell_word(value)));
    }
    line
}

fn word_ranges(line: &str) -> Vec<std::ops::Range<usize>> {
    let mut words = Vec::new();
    let mut start = None;
    for (i, c) in line.char_indices() {
        match (c.is_whitespace(), start) {
            (true, Some(s)) => {
                words.push(s..i);
                start = None;
            }
            (false, None) => start = Some(i),
            _ => {}
        }
    }
    if let Some(s) = start {
        words.push(s..line.len());
    }
    words
}

/// `line` with the word ranges of the given flags removed, and everything else kept byte for byte (quoted JSON
/// included). `valued` flags also drop the word after them, or take their value after `=`.
fn without_flags(line: &str, valued: &[&str], bare: &[&str]) -> String {
    let words = word_ranges(line);
    let mut drop = vec![false; words.len()];
    for (i, range) in words.iter().enumerate() {
        let word = &line[range.clone()];
        if bare.contains(&word) || valued.iter().any(|f| word.strip_prefix(f).is_some_and(|rest| rest.starts_with('='))) {
            drop[i] = true;
        } else if valued.contains(&word) {
            drop[i] = true;
            if let Some(next) = drop.get_mut(i + 1) {
                *next = true;
            }
        }
    }
    cut_words(line, &words, &drop)
}

/// `line` without the `flag key=value` pairs whose value starts with `key=` (codex's `-c key=value` overrides).
fn without_overrides(line: &str, flags: &[&str], key: &str) -> String {
    let words = word_ranges(line);
    let mut drop = vec![false; words.len()];
    for (i, range) in words.iter().enumerate() {
        let pair = flags.contains(&&line[range.clone()]) && words.get(i + 1).is_some_and(|next| line[next.clone()].trim_start_matches(['\'', '"']).starts_with(key));
        if pair {
            drop[i] = true;
            drop[i + 1] = true;
        }
    }
    cut_words(line, &words, &drop)
}

impl Agent {
    /// The adapter for an agent program's name, whatever the session kind.
    pub(crate) fn named(program: &str) -> Option<Agent> {
        match program {
            "claude" => Some(Agent::Claude),
            "codex" => Some(Agent::Codex),
            "pi" => Some(Agent::Pi),
            _ => acp::named(program).map(Agent::Acp),
        }
    }
}

/// The words of a profile's command that pick a conversation (`--continue`, `-c`, `--resume`, `--session-id`; for codex
/// a `resume` subcommand), which ktrlr sets itself, as written. A start drops them: the agent refuses two of them
/// ("--session-id cannot be combined with --continue").
pub(crate) fn resume_flags_in(line: &str, program: &str) -> Vec<String> {
    let Some(agent) = Agent::named(program) else { return Vec::new() };
    let (words, drop) = agent.adapter().resume_words(line);
    words.iter().zip(&drop).filter(|(_, d)| **d).map(|(w, _)| line[w.clone()].to_owned()).collect()
}

/// Where records for the agent go: its stdin pipe, or a hosted agent's FIFO.
type Input = Arc<Mutex<Box<dyn Write + Send>>>;

/// A running structured process. `generation` tells its reader thread apart from a later process of the same session.
struct Process {
    stdin: Input,
    /// The daemon's own child; None for a hosted agent, which is not one after a restart.
    child: Option<Arc<Mutex<Child>>>,
    /// The agent's pid, or its host's, which leads its process group (`group`).
    pid: u32,
    generation: u64,
    /// Set for a hosted agent, which outlives the daemon.
    host: Option<host::Link>,
}

#[derive(Default)]
struct Conversation {
    transcript: Transcript,
    /// The view opened the conversation: its earlier turns are in and its process was started.
    loaded: bool,
    /// The transcript holds the earlier turns read from the agent's own history. `session.read` reads them without
    /// starting the process, so this is apart from `loaded`.
    history_read: bool,
    status: ConversationStatus,
    error: Option<String>,
    agent: Option<Agent>,
    process: Option<Process>,
    /// The running process's protocol state; replaced with each process.
    driver: Option<Box<dyn Fold>>,
    /// Open approvals: request id to what the answer needs (`Fold::held_for`).
    asking: BTreeMap<String, Value>,
    /// When each streaming item last went out.
    sent_at: HashMap<String, Instant>,
    /// Streaming items that changed since they last went out, and whether a flush for them is on its way: the last
    /// deltas of a burst would otherwise wait for the item's next change.
    unsent: HashSet<String>,
    flush_due: bool,
    /// When the running turn started (ms since the epoch), and the live line's words as last published.
    turn_started_at: Option<u64>,
    activity: Option<String>,
    /// The mode before the last `set_permission_mode`, which a refusal puts back.
    mode_before: Option<String>,
    /// The model before the last `set_model`, which a refusal puts back.
    model_before: Option<String>,
    /// The models the agent listed. They stay across a restart of its process: the list is the same.
    models: Vec<ModelChoice>,
    /// The commands and skills the agent listed, kept across a restart like the models.
    commands: Vec<CommandChoice>,
    /// The permission modes the running agent offers, for an agent whose adapter has no fixed list (ACP).
    modes: Vec<ModeInfo>,
    /// The model and effort the running agent reported, for a session that never chose any.
    seen_model: Option<String>,
    seen_effort: Option<String>,
    /// What the agent last reported of its context use. They stay across a restart of its process: the conversation
    /// it resumes holds the same context.
    context_used: Option<u64>,
    context_window: Option<u64>,
    /// The person's `!command` that runs now (`conversation.shell`).
    shell: Option<shell::Running>,
    /// A daemon that took over a hosted agent replays what it said while no daemon read it: the records fold as they
    /// came, but nothing goes out (no events, no replies, which the agent had already been sent) until it catches up.
    replaying: bool,
    /// The newest time a replayed record or noted item carried (ms since the epoch). A replay stamps its items with it,
    /// not with the time the daemon read them, so the turns keep their times and durations (t-dq3zdml1).
    replay_clock: u64,
    /// Finished `!command` runs the agent gets at the start of the next message.
    pending_shell: Vec<shell::Run>,
}

impl Conversation {
    fn end_turn(&mut self) {
        self.turn_started_at = None;
        self.activity = None;
    }

    /// The agent's process is gone, so nothing it had open can still finish: streaming items settle, open tool calls
    /// end as lost, a tool call cut off before any of its input arrived goes (it has nothing to show), and a turn it
    /// was in (`was`) ends with an interrupted mark. Answers whether the items changed.
    fn end_cut_off_turn(&mut self, was: ConversationStatus, now: u64) -> bool {
        let before = self.transcript.items.len();
        self.transcript.retain(|item| !cut_off_before_input(item));
        let mut changed = self.transcript.items.len() != before;
        for item in &mut self.transcript.items {
            let open_tool = item.tool.as_ref().is_some_and(|t| matches!(t.status, ToolStatus::Running | ToolStatus::Asking));
            if !item.streaming && !open_tool {
                continue;
            }
            item.streaming = false;
            if let Some(tool) = item.tool.as_mut().filter(|_| open_tool) {
                tool.status = ToolStatus::Lost;
                tool.request = None;
            }
            stamp(item, now);
            changed = true;
        }
        if in_turn(was) {
            let id = format!("cut-off-{now}");
            let event = HarnessEvent { kind: EventKind::Interrupted, summary: CUT_OFF.to_owned(), failed: false };
            self.transcript.entry(&id, || Item { event: Some(event), started_at: Some(now), ended_at: Some(now), ..adapter::item(id.clone(), ItemKind::Event) });
            changed = true;
        }
        changed
    }

    /// The live line's words now; whether they changed since they last went out.
    fn refresh_activity(&mut self) -> bool {
        let words = activity(self.status, self.agent, &self.transcript.items);
        let moved = words != self.activity;
        self.activity = words;
        moved
    }
}

/// When replayed `record` happened: its own `timestamp` when it has one, else the newest time the replay saw (`clock`).
/// claude stamps its user and assistant records but not the stream events before them, so those take the record before.
fn replayed_at(clock: &mut u64, record: &Value) -> u64 {
    if let Some(at) = record["timestamp"].as_str().and_then(|t| t.parse::<jiff::Timestamp>().ok()).and_then(|t| u64::try_from(t.as_millisecond()).ok()) {
        *clock = (*clock).max(at);
    }
    if *clock == 0 { now_ms() } else { *clock }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The mark a turn gets when the agent's process ended inside it: a restart, a crash or a stop.
const CUT_OFF: &str = "Interrupted: the agent stopped before its turn ended";

fn cut_off_before_input(item: &Item) -> bool {
    item.tool.as_ref().is_some_and(|t| matches!(t.status, ToolStatus::Running | ToolStatus::Asking) && t.output.is_empty() && t.input.as_object().is_none_or(Map::is_empty))
}

/// Marks when an item started and when it settled, as the daemon sees them happen.
fn stamp(item: &mut Item, now: u64) {
    item.started_at.get_or_insert(now);
    let settled = !item.streaming && item.tool.as_ref().is_none_or(|t| !matches!(t.status, ToolStatus::Running | ToolStatus::Asking));
    if settled {
        item.ended_at.get_or_insert(now);
    }
}

/// What the agent does now, in words for the live status line; None while no turn runs.
fn activity(status: ConversationStatus, agent: Option<Agent>, items: &[Item]) -> Option<String> {
    match status {
        ConversationStatus::Stopped | ConversationStatus::Idle => None,
        ConversationStatus::Starting => Some(format!("Starting {}", agent.map_or("the agent", Agent::as_str))),
        ConversationStatus::Blocked => Some("Waiting for your answer".to_owned()),
        ConversationStatus::Working => Some(items.iter().rev().take_while(|i| i.kind != ItemKind::User).find_map(live_step).unwrap_or_else(|| "Working".to_owned())),
    }
}

fn live_step(item: &Item) -> Option<String> {
    match item.kind {
        ItemKind::Thinking if item.streaming => Some("Thinking".to_owned()),
        ItemKind::Assistant if item.streaming => Some("Writing the answer".to_owned()),
        ItemKind::Tool => item.tool.as_ref().filter(|t| item.streaming || t.status == ToolStatus::Running).map(|t| tool_step(&t.name, &t.input)),
        _ => None,
    }
}

/// "Running cargo test", "Editing lib.rs": the tool's verb and what it works on, across claude's, codex's and pi's names.
fn tool_step(name: &str, input: &Value) -> String {
    let field = |key: &str| input[key].as_str().map(str::trim).filter(|v| !v.is_empty());
    let file = || field("file_path").or_else(|| field("path")).or_else(|| field("notebook_path")).map(|p| p.rsplit('/').next().unwrap_or(p).to_owned());
    let (verb, subject) = match name.to_lowercase().as_str() {
        "bash" | "shell" => ("Running", field("command").and_then(|c| c.lines().next()).map(str::to_owned)),
        "read" => ("Reading", file()),
        "write" => ("Writing", file()),
        "edit" | "multiedit" | "notebookedit" => ("Editing", file()),
        "grep" | "glob" | "find" | "ls" => ("Searching", field("pattern").or_else(|| field("path")).map(str::to_owned)),
        "webfetch" => ("Fetching", field("url").map(str::to_owned)),
        "websearch" => ("Searching the web for", field("query").map(str::to_owned)),
        "task" | "agent" => ("Running a subagent:", field("description").map(str::to_owned)),
        _ => return format!("Running {name}"),
    };
    match subject {
        Some(subject) => format!("{verb} {}", clip_words(&subject, 80)),
        None => format!("{verb} {}", if name.is_empty() { "a tool" } else { name }),
    }
}

/// `text` cut after `max` characters with an ellipsis, or whole when it fits.
pub(crate) fn clip_words(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}\u{2026}", &text[..at]),
        None => text.to_owned(),
    }
}

/// One conversation: a session's main agent (`terminal` None), or an agent terminal opened beside it, by name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ConvKey {
    session: String,
    terminal: Option<String>,
}

impl ConvKey {
    pub(crate) fn main(session: &str) -> ConvKey {
        ConvKey { session: session.to_owned(), terminal: None }
    }

    pub(crate) fn extra(session: &str, terminal: &str) -> ConvKey {
        ConvKey { session: session.to_owned(), terminal: Some(terminal.to_owned()) }
    }

    /// The address `session.send` answers for text this conversation took.
    fn address(&self) -> String {
        match &self.terminal {
            None => format!("conversation/{}", self.session),
            Some(name) => format!("conversation/{}/{name}", self.session),
        }
    }
}

/// The command a conversation's agent runs, kept once it moves to the conversation view: an agent opened in a tab of
/// its own (`claude` in a pi session) is not the session's agent, and with its terminal gone nothing else names it.
const COMMAND_PROP: &str = "ktrlr.agent_command";
/// What that command runs (`Identity`), kept beside it.
const DRIVER_PROP: &str = "ktrlr.agent_driver";
const ADAPTER_PROP: &str = "ktrlr.agent_adapter";
const VARIANT_PROP: &str = "ktrlr.agent_variant";
const WRAPPER_PROP: &str = "ktrlr.agent_wrapper";
/// The props that say what a slot's agent runs: a slot that takes another agent drops them all.
pub(crate) const RUNS_PROPS: [&str; 5] = [COMMAND_PROP, DRIVER_PROP, ADAPTER_PROP, VARIANT_PROP, WRAPPER_PROP];

fn identity_in(props: &Map<String, Value>) -> Option<Identity> {
    let text = |prop: &str| props.get(prop).and_then(Value::as_str).map(str::to_owned);
    Some(Identity { driver: text(DRIVER_PROP)?, adapter: text(ADAPTER_PROP), variant: text(VARIANT_PROP), wrapper: text(WRAPPER_PROP) })
}

fn keep_runs(props: &mut Map<String, Value>, command: &str, identity: Option<&Identity>) {
    RUNS_PROPS.iter().for_each(|prop| drop(props.remove(*prop)));
    props.insert(COMMAND_PROP.to_owned(), Value::String(command.to_owned()));
    let Some(identity) = identity else { return };
    for (prop, value) in [(DRIVER_PROP, Some(&identity.driver)), (ADAPTER_PROP, identity.adapter.as_ref()), (VARIANT_PROP, identity.variant.as_ref()), (WRAPPER_PROP, identity.wrapper.as_ref())] {
        if let Some(value) = value {
            props.insert(prop.to_owned(), Value::String(value.clone()));
        }
    }
}

/// The labels that carry `identity` on an agent terminal.
pub(crate) fn identity_labels(identity: Option<&Identity>) -> Vec<(String, String)> {
    let Some(identity) = identity else { return Vec::new() };
    [(AGENT_DRIVER_LABEL, Some(&identity.driver)), (AGENT_ADAPTER_LABEL, identity.adapter.as_ref()), (AGENT_VARIANT_LABEL, identity.variant.as_ref()), (AGENT_WRAPPER_LABEL, identity.wrapper.as_ref())]
        .into_iter()
        .filter_map(|(label, value)| Some((label.to_owned(), value?.clone())))
        .collect()
}

/// What an agent terminal runs. One started before terminals carried the label says it by its own command line, or by
/// its name, which was its program's.
pub(crate) fn terminal_identity(terminal: &Terminal) -> Option<Identity> {
    let label = |key: &str| terminal.labels.get(key).cloned();
    match label(AGENT_DRIVER_LABEL) {
        Some(driver) => Some(Identity { driver, adapter: label(AGENT_ADAPTER_LABEL), variant: label(AGENT_VARIANT_LABEL), wrapper: label(AGENT_WRAPPER_LABEL) }),
        None => identity_of(&label(AGENT_COMMAND_LABEL).or_else(|| label(TERMINAL_LABEL).map(|name| terminal_program(&name)))?),
    }
}

/// What `command` runs, by its program word. This is the one place a command line says which agent it is: whoever
/// starts an agent keeps the answer (`Launch::identity`, a slot's props, a terminal's labels), and everything after
/// reads that.
pub(crate) fn identity_of(command: &str) -> Option<Identity> {
    Agent::named(&program(command)).map(|agent| Identity::of(agent.as_str()))
}

/// The command of agent `name` (a profile's, else `name` as a command line) and what it runs. A profile whose
/// command's program ktrlr does not know (a renamed binary, a command inside a wrapper) runs the agent the profile is
/// named after.
pub(crate) fn resolve_agent(inner: &Inner, agents: &ktrlr_ops::agent::rules::AgentsConfig, name: &str) -> Result<(String, Option<Identity>), RpcError> {
    resolve_agent_with_wrapper(inner, agents, name, None)
}

pub(crate) fn resolve_agent_with_wrapper(inner: &Inner, agents: &ktrlr_ops::agent::rules::AgentsConfig, name: &str, wrap: Option<&str>) -> Result<(String, Option<Identity>), RpcError> {
    let registry = inner.agent_drivers.registry();
    let (driver_name, variant_name) = name.split_once(':').map_or((name, None), |(base, variant)| (base, Some(variant)));
    let settings = agents.settings.get(driver_name);
    if let Some(driver) = registry.get(driver_name) {
        let (_, variant) = registry.select(name).map_err(|error| RpcError::new(ErrorKind::Invalid, error.to_string()))?;
        let profile = agents.profiles.get(driver_name).map(|_| crate::rules::agent_command(agents, driver_name));
        let command = Launch {
            line: profile.as_deref(),
            flags: settings.map_or(&[], |settings| settings.flags.as_slice()),
            permission: settings.and_then(|settings| settings.permission.as_deref()),
            ..Launch::default()
        }
        .build_variant(driver, variant)
        .map_err(|error| RpcError::new(ErrorKind::Invalid, error.to_string()))?
        .line(shell_word);
        let mut identity = Identity::of(driver_name);
        let adapter = match driver.integration {
            driver::Integration::Claude => "claude",
            driver::Integration::Codex => "codex",
            driver::Integration::Pi => "pi",
            driver::Integration::Acp => Agent::named(&program(&command))
                .filter(|agent| matches!(agent, Agent::Acp(_)))
                .ok_or_else(|| RpcError::new(ErrorKind::Invalid, format!("agent driver {driver_name:?} needs a supported ACP executable")))?
                .as_str(),
            driver::Integration::None => "none",
        };
        identity.adapter = (adapter != driver_name).then(|| adapter.to_owned());
        identity.variant = variant_name.map(str::to_owned);
        let mut identity = Some(identity);
        crate::agent_wrappers::choose(inner, &mut identity, wrap.or(settings.and_then(|s| s.wrap.as_deref())))?;
        return Ok((command, identity));
    }
    let (command, mut identity) = legacy_agent(agents, name);
    crate::agent_wrappers::choose(inner, &mut identity, wrap.or(settings.and_then(|s| s.wrap.as_deref())))?;
    Ok((command, identity))
}

fn legacy_agent(agents: &ktrlr_ops::agent::rules::AgentsConfig, name: &str) -> (String, Option<Identity>) {
    let command = crate::rules::agent_command(agents, name);
    let named = || agents.profiles.contains_key(name).then(|| Agent::named(name)).flatten().map(|agent| Identity::of(agent.as_str()));
    let identity = identity_of(&command).or_else(named);
    (command, identity)
}

/// The name agent `name` (a profile or a command line) goes by in the settings kept per agent (`agents.open_in`,
/// `agent_wiring`, the permission levels): its driver's, else its program's.
pub(crate) fn agent_key(agents: &ktrlr_ops::agent::rules::AgentsConfig, name: &str) -> String {
    let (command, identity) = legacy_agent(agents, name);
    identity.map_or_else(|| program(&command), |identity| identity.driver)
}

/// The name a session's own agent signs a review or a memory with.
pub(crate) fn author_name(session: &Session) -> Option<String> {
    let command = session.launch.agent.as_deref()?;
    Some(terminal_name(agent_identity(session, command).as_ref(), command).to_lowercase())
}

/// What a session's own agent runs. A record older than `Launch::identity` says it by its command.
pub(crate) fn agent_identity(session: &Session, command: &str) -> Option<Identity> {
    session.launch.identity.clone().or_else(|| identity_of(command))
}

/// The name an agent's terminal goes by: its driver's, so a renamed binary's tab still reads as its agent, else its
/// program's.
pub(crate) fn terminal_name(identity: Option<&Identity>, command: &str) -> String {
    identity.map_or_else(|| agent_name(command), |identity| identity.driver.clone())
}

/// An extra agent's fields in its `props.conversations` entry, with the main agent's prop each stands for.
const SLOT_FIELDS: [(&str, &str); 9] = [
    ("view", VIEW_PROP),
    ("mode", MODE_PROP),
    ("model", MODEL_PROP),
    ("effort", EFFORT_PROP),
    ("command", COMMAND_PROP),
    ("driver", DRIVER_PROP),
    ("adapter", ADAPTER_PROP),
    ("variant", VARIANT_PROP),
    ("wrapper", WRAPPER_PROP),
];
const SLOT_ID_FIELD: &str = "agent_session_id";

fn extra_entry<'a>(props: &'a Map<String, Value>, name: &str) -> Option<&'a Map<String, Value>> {
    props.get(CONVERSATIONS_PROP)?.as_object()?.get(name)?.as_object()
}

/// `session` as conversation `key` sees it. For an extra agent, its `props.conversations` entry's view, settings and
/// conversation id stand in the main agent's props and `agent_session_id`, so the code that reads a session serves
/// every conversation. Write those fields with `update_slot`, never `update_record`.
fn as_slot(session: &Session, key: &ConvKey) -> Session {
    let Some(name) = &key.terminal else { return session.clone() };
    let mut seen = session.clone();
    let entry = extra_entry(&session.props, name);
    for (field, prop) in SLOT_FIELDS {
        match entry.and_then(|e| e.get(field)).filter(|v| v.is_string()) {
            Some(value) => drop(seen.props.insert(prop.to_owned(), value.clone())),
            None => drop(seen.props.remove(prop)),
        }
    }
    seen.agent_session_id = entry.and_then(|e| e.get(SLOT_ID_FIELD)).and_then(Value::as_str).map(str::to_owned);
    seen
}

/// Changes conversation `key`'s fields as `as_slot` shows them: the session's own for the main agent, its
/// `props.conversations` entry for an extra.
fn update_slot(inner: &Arc<Inner>, key: &ConvKey, change: impl FnOnce(&mut Map<String, Value>, &mut Option<String>)) -> Result<(), RpcError> {
    let Some(name) = key.terminal.clone() else {
        return update_record(inner, &key.session, None, |s| change(&mut s.props, &mut s.agent_session_id)).map(drop);
    };
    let slot_key = key.clone();
    update_record(inner, &key.session, None, move |s| {
        let mut seen = as_slot(s, &slot_key);
        change(&mut seen.props, &mut seen.agent_session_id);
        let mut entry = Map::new();
        for (field, prop) in SLOT_FIELDS {
            if let Some(value) = seen.props.remove(prop) {
                entry.insert(field.to_owned(), value);
            }
        }
        if let Some(id) = seen.agent_session_id {
            entry.insert(SLOT_ID_FIELD.to_owned(), Value::String(id));
        }
        let all = s.props.entry(CONVERSATIONS_PROP).or_insert_with(|| Value::Object(Map::new()));
        if !all.is_object() {
            *all = Value::Object(Map::new());
        }
        all.as_object_mut().expect("made an object").insert(name, Value::Object(entry));
    })
    .map(drop)
}

/// The conversation ids a session's agents hold, but `except`'s: codex's newest thread must not be one of them.
fn held_ids(session: &Session, except: &ConvKey) -> Vec<String> {
    let main = (except.terminal.is_some()).then(|| session.agent_session_id.clone()).flatten();
    let extras = session.props.get(CONVERSATIONS_PROP).and_then(Value::as_object).into_iter().flatten().filter(|(name, _)| except.terminal.as_deref() != Some(name.as_str()));
    main.into_iter().chain(extras.filter_map(|(_, e)| e.get(SLOT_ID_FIELD).and_then(Value::as_str).map(str::to_owned))).collect()
}

/// A conversation and the session as it sees it.
pub(crate) struct Slot {
    key: ConvKey,
    /// `as_slot` of the session record.
    session: Session,
    /// The command this conversation's agent runs (`slot_runs`).
    command: String,
    /// What that command runs.
    identity: Option<Identity>,
}

impl Slot {
    pub(crate) fn agent(&self) -> Option<Agent> {
        Agent::stored(self.identity.as_ref())
    }

    /// Whether this is a chat's own agent, which runs its workspace's command. An agent tab opened beside it (a pi tab
    /// in a claude chat) runs its own command, as in any session (t-rnsmjq9c).
    pub(crate) fn runs_workspace_command(&self) -> bool {
        runs_workspace_command(&self.session, &self.key)
    }

    /// The agent's name in the session: an extra's terminal name, else the main agent's, else what its terminal would be named.
    pub(crate) fn agent_name(&self) -> String {
        self.key.terminal.clone().or_else(|| sessions::agents::main_agent_name(&self.session)).unwrap_or_else(|| terminal_name(self.identity.as_ref(), &self.command))
    }

    /// The agent's name for a message: its driver's, else its command's program.
    fn program(&self) -> String {
        self.identity.as_ref().map_or_else(|| program(&self.command), |identity| identity.driver.clone())
    }
}

/// Whether conversation `key` of `session` runs the chat's workspace command: a chat's main agent, unless an extra agent
/// took the main slot when the first one ended (`promote_extra`).
fn runs_workspace_command(session: &Session, key: &ConvKey) -> bool {
    session.kind == Kind::Chat && key.terminal.is_none() && !session.props.contains_key(PROMOTED_PROP)
}

/// The session prop set while a chat's main slot holds an agent that was an extra tab: it runs its own command, not the
/// workspace's. `session.start` clears it, so a chat started again runs its workspace's agent.
pub(crate) const PROMOTED_PROP: &str = "ktrlr.main_promoted";

/// Makes the extra agent terminal `name` at `address` the main agent of chat `session`, after the main agent ended while
/// it ran (t-0w3pw5yn): its terminal carries the main slot label, and its conversation id, settings and command move from
/// its `props.conversations` entry into the main agent's fields. A send to the chat's main agent then reaches it.
pub(crate) fn promote_extra(inner: &Arc<Inner>, session: &str, terminal: &Terminal) -> Result<(), RpcError> {
    let name = terminal.labels.get(TERMINAL_LABEL).cloned().unwrap_or_default();
    inner.terminals.label(&terminal.address, &Labels::from([(AGENT_SLOT_LABEL.to_owned(), MAIN_AGENT_SLOT.to_owned())]))?;
    let command = terminal.labels.get(AGENT_COMMAND_LABEL).cloned().unwrap_or_else(|| terminal_program(&name));
    let identity = terminal_identity(terminal);
    let held = terminal.labels.get(AGENT_SESSION_LABEL).cloned();
    agent_sessions::update_record(inner, session, None, |s| {
        let entry = s.props.get_mut(CONVERSATIONS_PROP).and_then(Value::as_object_mut).and_then(|all| all.remove(&name)).and_then(|e| e.as_object().cloned()).unwrap_or_default();
        for (field, prop) in SLOT_FIELDS {
            match entry.get(field).filter(|v| v.is_string()) {
                Some(value) => drop(s.props.insert(prop.to_owned(), value.clone())),
                None => drop(s.props.remove(prop)),
            }
        }
        keep_runs(&mut s.props, &command, identity.as_ref());
        s.agent_session_id = entry.get(SLOT_ID_FIELD).and_then(Value::as_str).map(str::to_owned).or(held);
        s.props.insert(PROMOTED_PROP.to_owned(), Value::String(name.clone()));
    })?;
    tracing::info!(session, terminal = %name, "the chat's main agent ended while another agent ran: that agent is the main agent now");
    Ok(())
}

/// A command and what it runs.
type Runs = (String, Option<Identity>);

/// The command a slot kept when it moved to the conversation view. A record older than the kept identity says it by
/// that command.
fn kept_runs(props: &Map<String, Value>) -> Option<Runs> {
    let command = props.get(COMMAND_PROP).and_then(Value::as_str)?;
    Some((command.to_owned(), identity_in(props).or_else(|| identity_of(command))))
}

/// What a conversation's agent runs. A live terminal says: its `ktrlr.agent_command` label (a tab opened with its own
/// command, `claude` in a pi session), else its name's program. Without one, the command kept when it moved to the
/// conversation view. Else, or whenever that is the session's own agent, the session's (`own`), so its flags stay.
fn slot_runs(own: Runs, running: Option<&Terminal>, kept: Option<Runs>) -> Runs {
    let theirs = |(line, identity): &Runs| match (identity, &own.1) {
        (Some(theirs), Some(own)) => theirs.driver != own.driver,
        _ => program(line) != program(&own.0),
    };
    let found = match running {
        Some(terminal) => {
            terminal.labels.get(AGENT_COMMAND_LABEL).cloned().or_else(|| terminal.labels.get(TERMINAL_LABEL).map(|name| terminal_program(name))).map(|line| (line, terminal_identity(terminal)))
        }
        None => kept,
    };
    match found {
        Some(runs) if theirs(&runs) => runs,
        _ => own,
    }
}

/// The conversation `terminal` names in `session`. None, `agent` or the main agent terminal's name is the main
/// agent. An agent terminal opened beside it is an extra, by its name, while it runs or while its entry in
/// `props.conversations` holds its conversation. A main agent in the conversation view has no terminal, and its
/// program's name still names it: `session.open` gives no other terminal that name.
fn slot(inner: &Arc<Inner>, session: &Session, terminal: Option<&str>, command: String) -> Result<Slot, RpcError> {
    let live = agent_sessions::live_terminals(inner, session);
    let key = match terminal.filter(|t| *t != "agent") {
        None => ConvKey::main(&session.id),
        Some(name) => {
            let main = agent_sessions::main_agent(&live);
            if main.is_some_and(|t| t.labels.get(TERMINAL_LABEL).is_some_and(|n| n == name)) {
                ConvKey::main(&session.id)
            } else if extra_entry(&session.props, name).is_some() || agent_sessions::agent_terminal(&live, name).is_some() {
                ConvKey::extra(&session.id, name)
            } else if main.is_none() && name == terminal_name(agent_identity(session, &command).as_ref(), &command) {
                ConvKey::main(&session.id)
            } else {
                return Err(RpcError::new(ErrorKind::NotFound, format!("session {} has no agent terminal {name}", session.id))
                    .hint("name one of the session's agent terminals, or leave terminal out for its main agent"));
            }
        }
    };
    let seen = as_slot(session, &key);
    let own = (command.clone(), agent_identity(session, &command));
    // A promoted main agent runs its own command, kept when it took the slot, never the workspace's.
    let own = match kept_runs(&seen.props) {
        Some(kept) if key.terminal.is_none() && seen.props.contains_key(PROMOTED_PROP) => kept,
        _ => own,
    };
    let (command, identity) = slot_runs(own, slot_terminal(&live, &key), kept_runs(&seen.props));
    Ok(Slot { session: seen, key, command, identity })
}

/// The live terminal that runs conversation `key`'s agent.
fn slot_terminal<'a>(terminals: &'a [Terminal], key: &ConvKey) -> Option<&'a Terminal> {
    match &key.terminal {
        None => agent_sessions::main_agent(terminals),
        Some(name) => agent_sessions::agent_terminal(terminals, name),
    }
}

/// Every conversation runtime on this machine, under the state lock.
#[derive(Default)]
pub struct Conversations {
    by_key: BTreeMap<ConvKey, Conversation>,
}

impl Conversations {
    /// The status a session in the conversation view shows, as an agent terminal's status word: its main agent's.
    pub(crate) fn session_status(&self, session: &str) -> Option<&'static str> {
        self.by_key.get(&ConvKey::main(session)).and_then(|c| c.status.session_status())
    }

    fn keys_of(&self, session: &str) -> Vec<ConvKey> {
        self.by_key.keys().filter(|k| k.session == session).cloned().collect()
    }

    fn forget(&mut self, session: &str) {
        for key in self.keys_of(session) {
            if let Some(conversation) = self.by_key.remove(&key) {
                stop_process(conversation.process);
            }
        }
    }

    /// Ends each of the session's conversation processes and marks it stopped, keeping its items. The next view of a
    /// started session loads it again, which starts its process. Answers the conversations that were running.
    fn stop(&mut self, session: &str) -> Vec<(ConvKey, bool)> {
        let mut stopped = Vec::new();
        for key in self.keys_of(session) {
            let Some(conversation) = self.by_key.get_mut(&key) else { continue };
            conversation.loaded = false;
            let Some(process) = conversation.process.take() else { continue };
            stop_process(Some(process));
            conversation.driver = None;
            conversation.asking.clear();
            let was = std::mem::replace(&mut conversation.status, ConversationStatus::Stopped);
            conversation.end_turn();
            let cut = conversation.end_cut_off_turn(was, now_ms());
            stopped.push((key, cut));
        }
        stopped
    }
}

static GENERATION: AtomicU64 = AtomicU64::new(1);
static REQUESTS: AtomicU64 = AtomicU64::new(1);

/// The command an agent that takes its conversation over its protocol (codex's app-server, ACP) starts from: a code
/// session's agent with ktrlr's MCP wiring, or a chat's workspace command rendered fresh, since the conversation id
/// goes over the protocol, not the line.
fn protocol_command(inner: &Arc<Inner>, slot: &Slot, agent: &str) -> Result<String, RpcError> {
    protocol_line(inner, &slot.session, agent, &slot.command, slot.runs_workspace_command())
}

fn protocol_line(inner: &Arc<Inner>, session: &Session, agent: &str, command: &str, workspace_command: bool) -> Result<String, RpcError> {
    match session.kind {
        _ if workspace_command => Ok(crate::chats::agent_line(inner, session, session.agent_session_id.as_deref().unwrap_or_default(), false)?.0),
        Kind::Code => Ok(agent_sessions::wired(inner, Some(&Identity::of(agent)), command)),
        Kind::Chat => Ok(command.to_owned()),
    }
}

/// The agent command a session runs: its launch agent, or a chat's workspace command.
pub(crate) fn agent_command(inner: &Arc<Inner>, session: &Session) -> Result<String, RpcError> {
    match session.kind {
        Kind::Code => Ok(session.launch.agent.clone().unwrap_or_else(|| agent_sessions::DEFAULT_AGENT.to_owned())),
        Kind::Chat => crate::chats::command(inner, session),
    }
}

/// Whether the agent terminal named `name` can show as a conversation. Its name is its
/// program's (`agent_name`), with a number when it was opened beside another (`claude-2`).
pub(crate) fn terminal_program(name: &str) -> String {
    let program = match name.rsplit_once('-') {
        Some((program, n)) if !program.is_empty() && n.parse::<u32>().is_ok() => program,
        _ => name,
    };
    program.to_lowercase()
}

const VIEW_AGENTS: &str = "claude, codex and pi, and gemini, copilot and opencode through ACP";

/// Why agent `program` has no conversation view whatever its setting says; None when ktrlr has one for it.
pub(crate) fn no_view(program: &str) -> Option<String> {
    Agent::named(program).is_none().then(|| format!("{program} has no conversation view. Ktrlr has one for {VIEW_AGENTS}."))
}

/// Whether a newly started agent running `command` opens in the conversation view: this machine's
/// `agents.open_in` says so for its program, and ktrlr has a view for it.
/// Whether the agent picks its conversation id itself (codex's thread, an ACP agent's `session/new`). ktrlr then holds
/// no id for it until the agent reports one: an id ktrlr made up names nothing the agent has, and resuming it fails.
pub(crate) fn agent_picks_its_id(inner: &Inner, identity: Option<&Identity>) -> bool {
    let Some(identity) = identity else { return false };
    if matches!(Agent::stored(Some(identity)), Some(Agent::Acp(_))) {
        return true;
    }
    inner.agent_drivers.registry().get(&identity.driver).is_some_and(|driver| driver.session.id == IdSource::Agent)
}

pub(crate) fn opens_in_conversation(inner: &Inner, identity: Option<&Identity>) -> bool {
    let Some(identity) = identity else { return false };
    Agent::stored(Some(identity)).is_some_and(|agent| {
        let config = crate::lock(&inner.config);
        let view = &config.agents.open_in;
        let explicit = config.agents.settings.get(&identity.driver).and_then(|settings| settings.open_in);
        explicit.or_else(|| view.get(&identity.driver).or_else(|| view.get(agent.as_str())).copied()) == Some(AgentView::Conversation)
    })
}

/// Whether the session's main agent runs in the conversation view: a process is up for its conversation. A stop ends
/// it and a daemon restart forgets it, while the view stays.
pub(crate) fn main_runs(inner: &Inner, session: &str) -> bool {
    inner.state().conversations.by_key.get(&ConvKey::main(session)).is_some_and(|c| c.status != ConversationStatus::Stopped)
}

/// Puts a new agent in the conversation view before anything starts it: the session's main agent (`terminal` None),
/// whose terminal `spawn_terminals` then leaves out, or an extra agent named `terminal` running `command`.
pub(crate) fn place_new(inner: &Arc<Inner>, session: &str, terminal: Option<&str>, command: &str, identity: Option<&Identity>) -> Result<(), RpcError> {
    let key = match terminal {
        Some(name) => ConvKey::extra(session, name),
        None => ConvKey::main(session),
    };
    update_slot(inner, &key, |props, _| {
        props.insert(VIEW_PROP.to_owned(), Value::String(AgentView::Conversation.as_str().to_owned()));
        if terminal.is_some() {
            keep_runs(props, command, identity);
        }
    })
}

/// Starts the agent `place_new` placed, now that its session is active, and sends `prompt` as its first message.
pub(crate) fn start_new(inner: &Arc<Inner>, session: &str, terminal: Option<&str>, prompt: Option<&str>) -> Result<(), RpcError> {
    let record = resolve(&inner.state(), session)?;
    let placed = slot(inner, &record, terminal, agent_command(inner, &record).unwrap_or_default())?;
    crate::agent_trust::trust_for_claude(inner, placed.identity.as_ref(), std::path::Path::new(&record.path));
    let view = show(inner, session, terminal)?;
    inner.state().hub.publish(Topic::Sessions, "conversation.changed", serde_json::to_value(view).expect("a view is JSON"));
    if let Some(text) = prompt.filter(|p| !p.trim().is_empty()) {
        send(inner, ConversationSendIn { session: session.to_owned(), terminal: terminal.map(str::to_owned), agent: None, text: text.to_owned(), attachments: Vec::new(), start: false })?;
    }
    Ok(())
}

/// The adapter key of an agent command: its terminal name lowercased, so a session row's `conversation` flag
/// (`terminal_program`, read from that name) and the adapter always agree, the claude default included.
pub(crate) fn program(command: &str) -> String {
    agent_name(command).to_lowercase()
}

pub(crate) fn codex_home(inner: &Inner) -> Option<PathBuf> {
    inner.options.codex_home.clone().or_else(codex::home_from_env)
}

/// The runtime of conversation `key`, remembering which agent it runs.
fn entry<'a>(state: &'a mut State, key: &ConvKey, agent: Agent) -> &'a mut Conversation {
    let conversation = state.conversations.by_key.entry(key.clone()).or_default();
    conversation.agent = Some(agent);
    conversation
}

fn agent_word(state: &State, key: &ConvKey) -> &'static str {
    state.conversations.by_key.get(key).and_then(|c| c.agent).map_or("", Agent::as_str)
}

/// `session` is `as_slot` of the record for `key`.
fn view_of(state: &State, key: &ConvKey, session: &Session, agent: &str, with_items: bool) -> ConversationView {
    let conversation = state.conversations.by_key.get(key);
    let settings = settings_of(session);
    ConversationView {
        session: session.id.clone(),
        machine: session.machine.clone(),
        terminal: key.terminal.clone(),
        view: AgentView::of(&session.props),
        status: conversation.map(|c| c.status).unwrap_or_default(),
        agent: agent.to_owned(),
        agent_session_id: session.agent_session_id.clone(),
        first_prompt: conversation.and_then(|c| first_prompt(&c.transcript.items)),
        last_used_ms: conversation.and_then(|c| c.transcript.items.iter().filter_map(|i| i.ended_at.or(i.started_at)).max()),
        items: if with_items { conversation.map(|c| c.transcript.items.clone()).unwrap_or_default() } else { Vec::new() },
        error: conversation.and_then(|c| c.error.clone()),
        turn_started_at: conversation.and_then(|c| c.turn_started_at),
        activity: conversation.and_then(|c| c.activity.clone()),
        mode: mode_of(session).map(str::to_owned),
        modes: conversation.and_then(|c| c.agent.map(|a| mode_list(c, a))).unwrap_or_default().into_iter().map(|m| m.value).collect(),
        mode_info: conversation.and_then(|c| c.agent.map(|a| mode_list(c, a))).unwrap_or_default(),
        model: settings.model.map(str::to_owned).or_else(|| conversation.and_then(|c| c.seen_model.clone())),
        effort: settings.effort.map(str::to_owned).or_else(|| conversation.and_then(|c| c.seen_effort.clone())),
        models: conversation.map(|c| c.models.clone()).unwrap_or_default(),
        context: conversation.and_then(|c| ContextUse::of(c.context_used?, c.context_window?)),
        commands: conversation.map(|c| with_terminal_commands(c.commands.clone(), c.agent)).unwrap_or_default(),
    }
}

/// `commands` and after them the agent's terminal-only commands it does not list itself.
fn with_terminal_commands(mut commands: Vec<CommandChoice>, agent: Option<Agent>) -> Vec<CommandChoice> {
    let Some(agent) = agent else { return commands };
    for (name, description) in agent.adapter().terminal_commands() {
        if !commands.iter().any(|c| c.name == *name) {
            let insert = format!("/{name}");
            commands.push(CommandChoice { name: (*name).to_owned(), description: (*description).to_owned(), hint: None, kind: "terminal".to_owned(), insert });
        }
    }
    commands
}

/// The conversation's view without its items. The event leaves the `items` field out, not empty: a client replaces
/// what it holds with an event's `items` (`publish_restarted`), so an empty list would clear its feed on every status
/// change (t-nyvg39kn).
fn publish_changed(state: &mut State, key: &ConvKey) {
    let Ok(session) = state.sessions.get(&key.session) else { return };
    let view = view_of(state, key, &as_slot(&session, key), agent_word(state, key), false);
    let mut data = serde_json::to_value(view).expect("a view is JSON");
    data.as_object_mut().expect("a view is an object").remove("items");
    state.hub.publish(Topic::Sessions, "conversation.changed", data);
    publish(state, &session, "session.updated");
}

/// The whole conversation with its items, after the agent's record replaced them: a client replaces what it holds.
fn publish_restarted(state: &mut State, key: &ConvKey) {
    let Ok(session) = state.sessions.get(&key.session) else { return };
    let view = view_of(state, key, &as_slot(&session, key), agent_word(state, key), true);
    state.hub.publish(Topic::Sessions, "conversation.changed", serde_json::to_value(view).expect("a view is JSON"));
}

fn publish_item(state: &mut State, key: &ConvKey, item: &Item) {
    let mut data = json!({ "session": key.session, "machine": sessions::LOCAL_MACHINE, "item": item });
    if let Some(name) = &key.terminal {
        data["terminal"] = Value::String(name.clone());
    }
    state.hub.publish(Topic::Sessions, "conversation.item", data);
}

/// Reads the conversation's earlier turns into the session's conversation, once: claude's from its transcript file;
/// codex's come with `thread/resume`, so its process starts now.
fn load(inner: &Arc<Inner>, slot: &Slot, agent: Agent) -> Result<(), RpcError> {
    let (key, session) = (&slot.key, &slot.session);
    if inner.state().conversations.by_key.get(key).is_some_and(|c| c.loaded) {
        return Ok(());
    }
    if agent.adapter().history_from_process() {
        entry(&mut inner.state(), key, agent).loaded = true;
        if session.agent_session_id.as_deref().is_some_and(|id| has_transcript(inner, session, agent, id)) {
            ensure_process(inner, slot, agent)?;
        }
        return Ok(());
    }
    read_history(inner, slot, agent);
    {
        let mut state = inner.state();
        let conversation = entry(&mut state, key, agent);
        if conversation.loaded {
            return Ok(());
        }
        conversation.loaded = true;
    }
    // claude and pi list their models only over their own protocol, so the process starts with the view: the
    // composer's model chip works before the first message (Hayden, t-hc0fz5hb). It waits idle until a send.
    if let Err(e) = ensure_process(inner, slot, agent) {
        entry(&mut inner.state(), key, agent).error = Some(e.message);
    }
    Ok(())
}

/// Reads the earlier turns into the conversation, once, through the agent's adapter and without starting the
/// session's agent. A conversation whose process brought them back when the view loaded it holds them already.
fn read_history(inner: &Arc<Inner>, slot: &Slot, agent: Agent) {
    if !agent.adapter().reads_history() {
        return;
    }
    let session = &slot.session;
    if inner.state().conversations.by_key.get(&slot.key).is_some_and(|c| c.history_read || (agent.adapter().history_from_process() && c.loaded)) {
        return;
    }
    let mut transcript = match agent.adapter().read_history(inner, slot) {
        Ok(read) => read,
        Err(e) => {
            tracing::warn!(session = %session.id, agent = agent.adapter().name(), "cannot read the conversation's history: {e}");
            return;
        }
    };
    transcript.items.iter_mut().for_each(|item| adapter::set_tool_kind(agent.adapter(), item));
    let mut state = inner.state();
    let conversation = entry(&mut state, &slot.key, agent);
    if !conversation.history_read {
        conversation.transcript = transcript;
        conversation.history_read = true;
    }
}

/// The variables of every process the Conversation View starts for an agent (its turns, history reads and summaries):
/// the session it acts for, `KTRLR_VIEW=conversation` and the agent's name in `KTRLR_AGENT`. A process that is no agent of the
/// session (a probe that lists what an agent program offers) names none.
fn agent_env(inner: &Inner, session: &Session, agent: Option<&str>) -> Vec<(&'static str, String)> {
    let mut env = vec![("KTRLR_SESSION", format!("{}/{}", inner.machines.machine_id, session.id)), (agent_sessions::VIEW_ENV, "conversation".to_owned())];
    env.extend(agent.map(|name| (agent_sessions::AGENT_ENV, name.to_owned())));
    env
}

/// How long a read waits for codex to start and answer `thread/read`.
const HISTORY_DEADLINE: Duration = Duration::from_secs(15);

/// The session's codex thread as codex itself answers it, from a `codex app-server` that lives for this one read: the
/// same command, flags and login as the session's agent, with no turn and no model call. It pages `thread/turns/list`,
/// and asks `thread/read` for the whole thread when codex has no such method. A session with no thread on disk yet
/// has no history.
fn codex_history(inner: &Arc<Inner>, slot: &Slot) -> Result<Transcript, String> {
    let session = &slot.session;
    let mut transcript = Transcript::default();
    let Some(thread) = session.agent_session_id.as_deref().filter(|id| has_transcript(inner, session, Agent::Codex, id)) else { return Ok(transcript) };
    let command = Agent::Codex.adapter().with_settings(&protocol_command(inner, slot, Agent::Codex.as_str()).map_err(|e| e.message)?, &settings_of(session), true);
    let line = crate::agent_wrappers::launch(inner, slot.identity.as_ref(), Path::new(&session.path), &codex::line(&command)).map_err(|e| e.message)?;
    let argv = agent_sessions::command_argv(&agent_sessions::login_shell(), &line);
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]).current_dir(&session.path).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    cmd.envs(agent_env(inner, session, Some(&slot.agent_name())));
    let mut child = spawn::spawn(&mut cmd).map_err(|e| format!("cannot start {}: {e}", program(&command)))?;
    let stdin = child.stdin.take().expect("stdin is piped");
    let stdout = child.stdout.take().expect("stdout is piped");
    let (tx, rx) = std::sync::mpsc::channel::<Value>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(record) = serde_json::from_str::<Value>(&line)
                && record["id"].is_u64()
                && tx.send(record).is_err()
            {
                return;
            }
        }
    });
    let mut call = OneShot { name: "codex", stdin, replies: rx, next: 0, deadline: Instant::now() + HISTORY_DEADLINE };
    let read = (|| {
        call.ask("initialize", codex::initialize_params())?.map_err(|e| format!("codex refused initialize: {e}"))?;
        call.tell("initialized")?;
        let mut cursor: Option<String> = None;
        loop {
            match call.ask("thread/turns/list", codex::turns_page(thread, cursor.as_deref()))? {
                Ok(result) => match codex::page(&mut transcript, &result).1 {
                    Some(next) => cursor = Some(next),
                    None => return Ok(()),
                },
                Err(_) if cursor.is_none() => {
                    let whole = call.ask("thread/read", json!({ "threadId": thread, "includeTurns": true }))?.map_err(|e| format!("codex refused thread/read: {e}"))?;
                    codex::history(&mut transcript, &whole["thread"]);
                    return Ok(());
                }
                Err(e) => return Err(format!("codex refused a later page of the thread: {e}")),
            }
        }
    })();
    drop(call);
    let _ = child.kill();
    let _ = child.wait();
    read.map(|()| transcript)
}

/// One request at a time to a codex app-server, each answer awaited before the next request.
pub(super) struct OneShot {
    /// The agent's name, for the errors.
    pub(super) name: &'static str,
    pub(super) stdin: ChildStdin,
    pub(super) replies: std::sync::mpsc::Receiver<Value>,
    pub(super) next: u64,
    pub(super) deadline: Instant,
}

impl OneShot {
    fn tell(&mut self, method: &str) -> Result<(), String> {
        writeln!(self.stdin, "{}", json!({ "method": method, "params": {} })).map_err(|e| format!("cannot write to {}: {e}", self.name))
    }

    /// The outer error: codex is gone or slow. The inner one: codex answered with an error.
    pub(super) fn ask(&mut self, method: &str, params: Value) -> Result<Result<Value, String>, String> {
        self.next += 1;
        let id = self.next;
        writeln!(self.stdin, "{}", json!({ "id": id, "method": method, "params": params })).map_err(|e| format!("cannot write to {}: {e}", self.name))?;
        loop {
            let left = self.deadline.saturating_duration_since(Instant::now());
            let record = self.replies.recv_timeout(left).map_err(|e| match e {
                std::sync::mpsc::RecvTimeoutError::Timeout => format!("{} did not answer in time", self.name),
                std::sync::mpsc::RecvTimeoutError::Disconnected => format!("{} ended without an answer", self.name),
            })?;
            if record["id"] == id {
                return Ok(match record.get("error") {
                    Some(error) => Err(error["message"].as_str().unwrap_or("codex refused the request").to_owned()),
                    None => Ok(record["result"].clone()),
                });
            }
        }
    }
}

fn show(inner: &Arc<Inner>, reference: &str, terminal: Option<&str>) -> Result<ConversationView, RpcError> {
    let session = resolve(&inner.state(), reference)?;
    let command = agent_command(inner, &session).unwrap_or_default();
    let slot = slot(inner, &session, terminal, command)?;
    let agent = slot.agent();
    if let Some(agent) = agent.filter(|_| AgentView::of(&slot.session.props) == AgentView::Conversation) {
        // A stopped session's agent starts with the session, not with a look at it: the view shows its history.
        if session.state == SessionState::Active {
            load(inner, &slot, agent)?;
        } else if !agent.adapter().history_from_process() {
            read_history(inner, &slot, agent);
        }
    }
    Ok(view_of(&inner.state(), &slot.key, &slot.session, agent.map_or("", Agent::as_str), true))
}

/// Starts a started session's main agent again when it is in the conversation view, resuming its conversation, as a
/// start does for an agent in its terminal.
pub(crate) fn resume(inner: &Arc<Inner>, session: &Session) {
    if AgentView::of(&session.props) != AgentView::Conversation {
        return;
    }
    match show(inner, &session.id, None) {
        Ok(view) => inner.state().hub.publish(Topic::Sessions, "conversation.changed", serde_json::to_value(view).expect("a view is JSON")),
        Err(e) => tracing::warn!(session = %session.id, "cannot resume the conversation: {}", e.message),
    }
}

/// Starts the Conversation View agents of the active sessions that nothing kept running (t-hc9oqqbd). A daemon restart
/// reattaches hosted agents first (`host::reattach_all`), so this starts only those whose host is gone: after a reboot
/// or a crash they came back only when someone opened them. It runs on a thread of its own, so the daemon does not
/// wait on agent starts; `load` marks a conversation loaded before it starts one, so a look at the same time starts
/// no second process.
pub(crate) fn resume_all_at_start(inner: &Arc<Inner>) {
    let inner = Arc::downgrade(inner);
    std::thread::spawn(move || {
        let Some(inner) = inner.upgrade() else { return };
        let Ok(sessions) = inner.state().sessions.list() else { return };
        for session in sessions.iter().filter(|s| s.state == SessionState::Active) {
            resume(&inner, session);
            let extras: Vec<String> = session
                .props
                .get(CONVERSATIONS_PROP)
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .filter(|(_, entry)| entry.get("view").and_then(Value::as_str) == Some(AgentView::Conversation.as_str()))
                .map(|(name, _)| name.clone())
                .collect();
            for name in extras {
                // A person may switch it to its terminal since the list was read; that switch wins.
                let still = inner
                    .state()
                    .sessions
                    .get(&session.id)
                    .ok()
                    .is_some_and(|s| s.props.get(CONVERSATIONS_PROP).and_then(|c| c.get(&name)).and_then(|e| e.get("view")).and_then(Value::as_str) == Some(AgentView::Conversation.as_str()));
                if !still {
                    continue;
                }
                if let Err(e) = show(&inner, &session.id, Some(&name)) {
                    tracing::warn!(session = %session.id, terminal = %name, "cannot bring back the extra agent: {}", e.message);
                }
            }
        }
    });
}

/// The conversation agent terminal `terminal` holds, for its tab's tooltip (resume model rule 6, t-c1l39iu1): its first
/// message and when its transcript last changed. `prompts` keeps each first message found, so a transcript is read once.
/// None for a terminal that names no conversation (a shell, a codex that has not said its thread).
pub(crate) fn about(inner: &Arc<Inner>, terminal: &Terminal, prompts: &mut BTreeMap<String, String>) -> Option<sessions::view::ConversationAbout> {
    let id = terminal.labels.get(AGENT_SESSION_LABEL)?.clone();
    let record = resolve(&inner.state(), terminal.labels.get(sessions::view::SESSION_LABEL)?).ok()?;
    let name = terminal.labels.get(TERMINAL_LABEL)?;
    let key = if terminal.labels.get(AGENT_SLOT_LABEL).is_some_and(|s| s == EXTRA_AGENT_SLOT) { ConvKey::extra(&record.id, name) } else { ConvKey::main(&record.id) };
    let seen = as_slot(&record, &key);
    let own = agent_command(inner, &record).ok()?;
    let own = (own.clone(), agent_identity(&record, &own));
    let (command, identity) = slot_runs(own, Some(terminal), kept_runs(&seen.props));
    let agent = Agent::stored(identity.as_ref())?;
    let file = agent.adapter().store(inner).and_then(|store| store.file(&record.path, &id));
    let last_used_ms = file.as_ref().and_then(|f| std::fs::metadata(f).ok()?.modified().ok()).and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64);
    if file.is_some() && !prompts.contains_key(&id) {
        let source = Slot { session: Session { agent_session_id: Some(id.clone()), ..seen }, key, command, identity };
        match agent.adapter().read_file_history(inner, &source) {
            Ok(history) => {
                if let Some(first) = first_prompt(&history.items) {
                    prompts.insert(id.clone(), first);
                }
            }
            Err(e) => tracing::debug!(session = %record.id, terminal = %name, "cannot read the conversation for its tab: {e}"),
        }
    }
    Some(sessions::view::ConversationAbout { first_prompt: prompts.get(&id).cloned(), id, last_used_ms })
}

const FIRST_PROMPT_CHARS: usize = 120;

/// The person's first message, on one line and cut to `FIRST_PROMPT_CHARS`.
fn first_prompt(items: &[Item]) -> Option<String> {
    let text = items.iter().find(|i| i.kind == ItemKind::User && !i.text.trim().is_empty())?.text.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(match text.char_indices().nth(FIRST_PROMPT_CHARS) {
        Some((cut, _)) => format!("{}…", text[..cut].trim_end()),
        None => text,
    })
}

/// Brings back the session's extra agents after a start (Hayden, t-c1l39iu1 Q4): one in the conversation view resumes
/// as the main agent does, and one in its terminal starts there again on its own conversation (`to_terminal`).
pub(crate) fn restart_extras(inner: &Arc<Inner>, session: &str) {
    let Ok(record) = resolve(&inner.state(), session) else { return };
    let extras: Vec<(String, bool)> = record
        .props
        .get(CONVERSATIONS_PROP)
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(name, entry)| (name.clone(), entry.get("view").and_then(Value::as_str) == Some(AgentView::Conversation.as_str())))
        .collect();
    for (name, in_view) in extras {
        let started = if in_view {
            show(inner, session, Some(&name)).map(|view| inner.state().hub.publish(Topic::Sessions, "conversation.changed", serde_json::to_value(view).expect("a view is JSON")))
        } else {
            restart_extra_terminal(inner, &record, &name).map(drop)
        };
        if let Err(e) = started {
            tracing::warn!(session, terminal = %name, "cannot bring back the extra agent: {}", e.message);
        }
    }
}

fn restart_extra_terminal(inner: &Arc<Inner>, record: &Session, name: &str) -> Result<String, RpcError> {
    let slot = slot(inner, record, Some(name), agent_command(inner, record)?)?;
    let Some(agent) = slot.agent() else {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{} runs no agent ktrlr knows", slot.command)));
    };
    to_terminal(inner, slot, agent, true)
}

/// Keeps the `props.conversations` entries of the extra agents a start brings back: each one in the conversation view
/// (it ends with `conversation.close`), and each terminal one whose terminal `runs`. A terminal extra whose tab closed
/// or whose agent exited stays gone.
pub(crate) fn keep_running_extras(props: &mut Map<String, Value>, runs: impl Fn(&str) -> bool) {
    let Some(all) = props.get_mut(CONVERSATIONS_PROP).and_then(Value::as_object_mut) else { return };
    all.retain(|name, entry| entry.get("view").and_then(Value::as_str) == Some(AgentView::Conversation.as_str()) || runs(name));
    if all.is_empty() {
        props.remove(CONVERSATIONS_PROP);
    }
}

/// Keeps `id` as the conversation of extra agent `name`, so a start brings it back on it.
pub(crate) fn hold_extra_conversation(inner: &Arc<Inner>, session: &str, name: &str, id: &str) {
    let id = id.to_owned();
    if let Err(e) = update_slot(inner, &ConvKey::extra(session, name), move |_, held| *held = Some(id)) {
        tracing::warn!(session, terminal = name, "cannot keep the extra agent's conversation id: {}", e.message);
    }
}

/// Whether a turn runs, so stopping the process would cut it off. A starting process has no turn: the view starts one
/// idle, and a send moves it to working at once.
fn in_turn(status: ConversationStatus) -> bool {
    matches!(status, ConversationStatus::Working | ConversationStatus::Blocked)
}

/// The refusal of a change that would end a claude process while a Stop hook it started still runs: the hook is the
/// process's child, so it ends too, and an `asyncRewake` hook's wake never comes (t-tiwztlr7).
fn stop_hook_conflict(conversation: &Conversation, session: &str, change: &str, hint: &str) -> Result<(), RpcError> {
    if !conversation.driver.as_ref().is_some_and(|d| d.stop_hook_running()) {
        return Ok(());
    }
    Err(RpcError::new(ErrorKind::Conflict, format!("the agent of session {session} is waiting on a Stop hook, and {change} ends its claude process, which ends the hook before it can wake the agent"))
        .hint(hint))
}

/// Whether the agent terminal of conversation `key` is in a turn. Another agent working beside it does not count: the
/// switch leaves that one running.
fn agent_terminal_working(state: &State, session: &Session, key: &ConvKey) -> bool {
    let Some(address) = state.live.terminals.get(&session.id).and_then(|ts| slot_terminal(ts, key)).map(|t| t.address.clone()) else { return false };
    agent_sessions::view(state, session).terminals.iter().any(|t| t.address == address && t.status.as_deref() == Some("working"))
}

fn switch(inner: &Arc<Inner>, input: ConversationViewIn) -> Result<ConversationView, RpcError> {
    let session = resolve(&inner.state(), &input.session)?;
    if session.state != SessionState::Active {
        return Err(RpcError::new(ErrorKind::Conflict, format!("session {} is not active; start it first", session.id)));
    }
    let command = agent_command(inner, &session)?;
    let slot = slot(inner, &session, input.terminal.as_deref(), command)?;
    let Some(agent) = slot.agent() else {
        let shown = slot.key.terminal.as_ref().map_or_else(|| format!("session {}", session.id), |name| format!("terminal {name} of session {}", session.id));
        return Err(RpcError::new(ErrorKind::Invalid, format!("{shown} runs {}, which has no conversation view", slot.program())).hint(format!("Ktrlr has one for {VIEW_AGENTS}")));
    };
    let terminal = slot.key.terminal.clone();
    if AgentView::of(&slot.session.props) == input.view {
        return show(inner, &session.id, terminal.as_deref());
    }
    match input.view {
        AgentView::Conversation => to_conversation(inner, slot, agent, input.force)?,
        AgentView::Terminal => {
            let address = to_terminal(inner, slot, agent, input.force)?;
            if let Some(text) = input.send.filter(|text| !text.trim().is_empty()) {
                send_when_ready(inner, address, text);
            }
        }
    }
    show(inner, &session.id, terminal.as_deref())
}

/// How long a terminal-only command waits for the agent terminal it was switched to.
const READY_LIMIT: Duration = Duration::from_secs(30);
const READY_POLL: Duration = Duration::from_millis(250);

/// Sends `text` to the agent terminal at `address` once its program reports idle, in the background: the switch answers
/// at once, and the TUI takes a few seconds to draw its prompt. A terminal that never gets there is left alone.
fn send_when_ready(inner: &Arc<Inner>, address: String, text: String) {
    let inner = inner.clone();
    std::thread::spawn(move || {
        let deadline = Instant::now() + READY_LIMIT;
        while Instant::now() < deadline {
            match inner.terminals.get(&address) {
                Ok(t) if t.status.as_ref().is_some_and(|s| s.state == "idle") => {
                    if let Err(e) = inner.terminals.send(&address, &text, &core_client::types::SendOptions::default()) {
                        tracing::warn!(terminal = %address, "cannot send {text:?} to the agent terminal: {}", e.message);
                    }
                    return;
                }
                Ok(t) if !t.is_live() => return,
                Err(e) if e.kind() == ErrorKind::NotFound => return,
                _ => {}
            }
            // A poll, not a watch: a watch's next change may never come, and this thread must end at the deadline.
            std::thread::sleep(READY_POLL);
        }
        tracing::warn!(terminal = %address, "the agent terminal did not get ready to take {text:?}");
    });
}

pub(crate) fn created(session: &Session) -> std::time::SystemTime {
    std::time::UNIX_EPOCH + std::time::Duration::from_nanos(u64::try_from(session.created_at.0).unwrap_or(0))
}

/// When core started `terminal`, from its record's `created_ms`.
fn terminal_started(terminal: &Terminal) -> Option<std::time::SystemTime> {
    terminal.extra.get("created_ms").and_then(Value::as_u64).map(|ms| std::time::UNIX_EPOCH + Duration::from_millis(ms))
}

/// The conversation an agent took in a terminal that ktrlr gave no id: the newest one in the folder since the terminal
/// started, leaving out the conversations the session's other agents hold. That is codex always, which picks its own
/// thread and tells a terminal launch nothing, and any agent in a terminal that carries no `ktrlr.agent_session`
/// (started from a caller's own argv), which filed its conversation under an id of its own (t-hd9vrzjw). No other
/// agent guesses (resume model rule 4, t-c1l39iu1): claude and pi start on the id their slot holds, and an agent with
/// no id starts a new conversation rather than take one that may be another agent's.
fn guess_id(inner: &Arc<Inner>, slot: &Slot, agent: Agent, terminal: Option<&Terminal>) -> Option<String> {
    let own_id = terminal.is_some_and(|t| !t.labels.contains_key(AGENT_SESSION_LABEL));
    if !agent.adapter().names_own_thread() && !own_id {
        return None;
    }
    let session = &slot.session;
    let since = terminal.and_then(terminal_started).unwrap_or_else(|| created(session));
    let held = inner.state().sessions.get(&slot.key.session).map(|record| held_ids(&record, &slot.key)).unwrap_or_default();
    agent.adapter().store(inner)?.newest(&session.path, since, &held)
}

fn to_conversation(inner: &Arc<Inner>, slot: Slot, agent: Agent, force: bool) -> Result<(), RpcError> {
    let Slot { key, session, command, identity } = &slot;
    if !force && agent_terminal_working(&inner.state(), session, key) {
        return Err(RpcError::new(ErrorKind::Conflict, format!("the agent of session {} is working", session.id)).hint("wait for its turn to end, or pass force to cut it off"));
    }
    let live = agent_sessions::live_terminals(inner, session);
    let terminal = slot_terminal(&live, key);
    let launched = terminal.filter(|_| key.terminal.is_some()).and_then(|t| t.labels.get(AGENT_SESSION_LABEL)).cloned();
    let known = session.agent_session_id.clone().or(launched).filter(|id| !agent.adapter().names_own_thread() || has_transcript(inner, session, agent, id));
    let id = known.or_else(|| guess_id(inner, &slot, agent, terminal));
    let known_models = inner.state().conversations.by_key.get(key).map(|c| c.models.clone()).unwrap_or_default();
    let history = id.as_deref().map(|id| history_of(inner, session, agent, id, &known_models)).unwrap_or_default();
    let mode = history.mode.or_else(|| mode_of(session).map(str::to_owned)).or_else(|| agent.adapter().command_mode(command));
    let (command_model, command_effort) = agent.adapter().command_choice(command);
    let settings = settings_of(session);
    let model = history.model.or_else(|| settings.model.map(str::to_owned)).or(command_model);
    let effort = history.effort.or_else(|| settings.effort.map(str::to_owned)).or(command_effort);
    // The record changes first: the agent terminal's end must not stop a chat whose agent moved to the conversation view.
    update_slot(inner, key, |props, agent_session_id| {
        props.insert(VIEW_PROP.to_owned(), Value::String(AgentView::Conversation.as_str().to_owned()));
        keep_runs(props, command, identity.as_ref());
        for (prop, value) in [(MODE_PROP, &mode), (MODEL_PROP, &model), (EFFORT_PROP, &effort)] {
            if let Some(value) = value {
                props.insert(prop.to_owned(), Value::String(value.clone()));
            }
        }
        if id.is_some() {
            *agent_session_id = id.clone();
        }
    })?;
    // Only this conversation's terminal: another agent beside it keeps running in its own.
    if let Some(terminal) = terminal {
        let ending = Labels::from([(ENDING_VIEW_LABEL.to_owned(), AgentView::Conversation.as_str().to_owned())]);
        if let Err(e) = inner.terminals.label(&terminal.address, &ending) {
            tracing::warn!(terminal = %terminal.address, "cannot mark the agent terminal as ending for the conversation view: {}", e.message);
        }
    }
    if let Some(terminal) = terminal {
        crate::agent_launches::ending(&terminal.address);
    }
    if let Some(terminal) = terminal
        && let Err(e) = inner.terminals.kill(&terminal.address)
        && e.kind() != ErrorKind::NotFound
    {
        tracing::warn!(terminal = %terminal.address, "cannot close the agent terminal for the conversation view: {}", e.message);
    }
    let record = resolve(&inner.state(), &key.session)?;
    let slot = Slot { session: as_slot(&record, key), key: key.clone(), command: command.clone(), identity: identity.clone() };
    let mut state = inner.state();
    let conversation = entry(&mut state, &slot.key, agent);
    conversation.loaded = false;
    conversation.history_read = false;
    conversation.error = None;
    conversation.status = ConversationStatus::Stopped;
    drop(state);
    load(inner, &slot, agent)?;
    let mut state = inner.state();
    publish_changed(&mut state, &slot.key);
    Ok(())
}

/// Answers the address of the agent terminal it started.
fn to_terminal(inner: &Arc<Inner>, slot: Slot, agent: Agent, force: bool) -> Result<String, RpcError> {
    let Slot { key, session, command, identity } = slot;
    {
        let mut state = inner.state();
        let conversation = entry(&mut state, &key, agent);
        if !force && in_turn(conversation.status) {
            return Err(RpcError::new(ErrorKind::Conflict, format!("the agent of session {} is working", session.id)).hint("wait for its turn to end, interrupt it, or pass force"));
        }
        if !force {
            stop_hook_conflict(conversation, &session.id, "the terminal view", "switch after the hook answers, or pass force to end it")?;
        }
        let process = conversation.process.take();
        conversation.driver = None;
        conversation.status = ConversationStatus::Stopped;
        conversation.asking.clear();
        conversation.end_turn();
        drop(state);
        stop_process(process);
    }
    update_slot(inner, &key, |props, _| drop(props.remove(VIEW_PROP)))?;
    // The stored record, not the published view: the view qualifies `workspace` with its machine, and a chat's command lookup takes the bare key.
    let record = resolve(&inner.state(), &session.id)?;
    let session = as_slot(&record, &key);
    let settings = settings_of(&session);
    // The workspace's command is the chat's own agent's alone: an agent tab beside it runs its own command (t-rnsmjq9c).
    let workspace_command = runs_workspace_command(&session, &key);
    // A chat's agents take their tools from the workspace; a session's take ktrl's wiring at each start.
    let own = if session.kind == Kind::Code { agent_sessions::wired(inner, identity.as_ref(), &command) } else { command.clone() };
    let line = match (&session.agent_session_id, workspace_command) {
        (Some(id), false) if has_transcript(inner, &session, agent, id) => {
            let command = agent.adapter().with_settings(&own, &settings, false);
            agent.adapter().terminal_line(&command, id)
        }
        // An agent that has not written its conversation yet starts it under the id it holds.
        (Some(id), false) => {
            let command = agent.adapter().with_settings(&own, &settings, false);
            agent.adapter().fresh_line(&command, id).unwrap_or(command)
        }
        // codex names its own thread, so a chat's id is codex's only once codex wrote that thread.
        (Some(id), true) if agent.adapter().names_own_thread() => {
            let resume = has_transcript(inner, &session, agent, id);
            match crate::chats::agent_line(inner, &session, id, resume)? {
                (line, false) if resume => agent.adapter().terminal_line(&agent.adapter().with_settings(&line, &settings, false), id),
                (line, _) => agent.adapter().with_settings(&line, &settings, false),
            }
        }
        (Some(id), true) => match crate::chats::agent_line(inner, &session, id, true)? {
            (line, true) => agent.adapter().with_settings(&line, &settings, false),
            (line, false) => agent.adapter().terminal_line(&agent.adapter().with_settings(&line, &settings, false), id),
        },
        _ => agent.adapter().with_settings(&own, &settings, false),
    };
    // The line must run the slot's own agent: another agent given this slot's conversation id cannot resume it.
    if let (Some(runs), Some(slot_agent)) = (identity_of(&line), &identity)
        && runs.driver != slot_agent.adapter.as_deref().unwrap_or(&slot_agent.driver)
    {
        update_slot(inner, &key, |props, _| drop(props.insert(VIEW_PROP.to_owned(), Value::String(AgentView::Conversation.as_str().to_owned()))))?;
        let shown = key.terminal.as_deref().unwrap_or(&slot_agent.driver);
        return Err(RpcError::new(ErrorKind::Conflict, format!("agent {shown} of session {} runs {}, and its start line would run {}: {line}", record.id, slot_agent.driver, runs.driver))
            .hint("nothing was started; the agent stays in the conversation view"));
    }
    let line = terminal_launch(inner, identity.as_ref(), &line);
    let after = if session.kind == Kind::Chat { agent_sessions::AfterAgent::Close } else { agent_sessions::AfterAgent::Shell };
    let argv = match agent_sessions::agent_terminal_argv(inner, &agent_sessions::login_shell(), Path::new(&session.path), identity.as_ref(), &line, None, after) {
        Ok(argv) => argv,
        Err(error) => {
            update_slot(inner, &key, |props, _| drop(props.insert(VIEW_PROP.to_owned(), Value::String(AgentView::Conversation.as_str().to_owned()))))?;
            return Err(error);
        }
    };
    let name = key.terminal.clone().unwrap_or_else(|| terminal_name(identity.as_ref(), &command));
    let mut spec = run_spec(inner, &record, None, &name, Role::Agent, argv);
    spec.labels.extend(identity_labels(identity.as_ref()));
    if session.kind == Kind::Code {
        spec.labels.insert(AGENT_COMMAND_LABEL.to_owned(), command.clone());
    }
    if key.terminal.is_some() {
        spec.labels.insert(AGENT_SLOT_LABEL.to_owned(), EXTRA_AGENT_SLOT.to_owned());
    }
    if let Some(id) = &session.agent_session_id {
        spec.labels.insert(AGENT_SESSION_LABEL.to_owned(), id.clone());
    }
    let address = crate::agent_launches::run(inner, &spec)?;
    let terminals = agent_sessions::live_terminals(inner, &record);
    let mut state = inner.state();
    state.live.terminals.insert(record.id.clone(), terminals);
    publish_changed(&mut state, &key);
    Ok(address)
}

/// The driver of a stored identity. None for an agent that has none yet (the ACP agents).
#[cfg(test)]
pub(crate) fn driver_for(identity: Option<&Identity>) -> Option<&'static Driver> {
    driver::built_in(&identity?.driver)
}

/// The argument words of a flag string ktrlr wrote itself.
pub(crate) fn words(flags: &str) -> Vec<String> {
    flags.split_whitespace().map(str::to_owned).collect()
}

fn line_of(driver: &Driver, launch: &Launch) -> String {
    launch.build(driver).expect("a build fails only over a permission level, and none is asked").line(shell_word)
}

/// `line` (a person's agent command, or a chat's rendered agent line) set on `conversation`, with `mode_args` after it.
pub(crate) fn built_line(driver: &Driver, line: &str, conversation: driver::Conversation, mode_args: &[String]) -> String {
    line_of(driver, &Launch { line: Some(line), conversation, mode_args, ..Launch::default() })
}

/// The line an agent terminal runs: `line` with what its driver puts right after the program word for a terminal, the
/// flags the line lacks and ktrlr's session hooks (`agent_wiring::session_hooks`). A line that runs no agent with a
/// driver stays as it is.
pub(crate) fn terminal_launch(inner: &Inner, identity: Option<&Identity>, line: &str) -> String {
    let registry = inner.agent_drivers.registry();
    let Some(driver) = identity.and_then(|identity| registry.get(&identity.driver)) else { return line.to_owned() };
    let hooks = if driver.terminal.hooks_args.is_empty() { None } else { session_hooks_dir(inner) };
    terminal_start(driver, line, hooks.as_deref())
}

/// The folder of ktrlr's session hooks, written. A plugin that cannot be written starts the terminal without it.
fn session_hooks_dir(inner: &Inner) -> Option<PathBuf> {
    let ktrl = match std::env::current_exe() {
        Ok(ktrl) => ktrl,
        Err(e) => {
            tracing::warn!("cannot find the ktrl binary for the agent's session hooks: {e}");
            return None;
        }
    };
    match crate::agent_wiring::session_hooks(&crate::agent_wiring::dir(&inner.options.paths.data_home), &ktrl) {
        Ok(dir) => Some(dir),
        Err(e) => {
            tracing::warn!(error = %e, "cannot write the claude session plugin; a /clear in the terminal goes unseen");
            None
        }
    }
}

pub(crate) fn terminal_start(driver: &Driver, line: &str, hooks_dir: Option<&Path>) -> String {
    let hooks_dir = hooks_dir.map(Path::to_string_lossy);
    line_of(driver, &Launch { line: Some(line), terminal: Some(InTerminal { hooks_dir: hooks_dir.as_deref() }), ..Launch::default() })
}

/// The line that runs `command` in its terminal on conversation `id` again. None when `command` runs no agent ktrlr
/// knows, or the agent has no transcript of `id`, so the caller starts a new conversation instead.
pub(crate) fn resume_line(inner: &Inner, session: &Session, identity: Option<&Identity>, command: &str, id: &str) -> Option<String> {
    let agent = Agent::stored(identity)?;
    if !has_transcript(inner, session, agent, id) {
        if let Some(elsewhere) = agent.adapter().store(inner).and_then(|store| store.file(&session.path, id)) {
            tracing::warn!(session = %session.id, conversation = id, file = %elsewhere.display(), "not resuming a conversation filed under another folder: a new one starts");
        }
        return None;
    }
    let registry = inner.agent_drivers.registry();
    Some(match identity.and_then(|i| registry.get(&i.driver)) {
        Some(driver) => built_line(driver, command, driver::Conversation::Resume(id), &[]),
        None => agent.adapter().terminal_line(command, id),
    })
}

/// The line that starts a new conversation of `command` under `id`, for an agent that takes its id up front (claude,
/// pi). None for any other program.
pub(crate) fn fresh_line(inner: &Inner, identity: Option<&Identity>, command: &str, id: &str) -> Option<String> {
    let registry = inner.agent_drivers.registry();
    let driver = registry.get(&identity?.driver)?;
    (driver.session.id == IdSource::Ktrlr && !driver.session.new.is_empty()).then(|| built_line(driver, command, driver::Conversation::New(id), &[]))
}

/// The line an extra agent terminal starts with, and the conversation id it gives the agent: claude and pi start a new
/// conversation under a new id, so its conversation view never resumes another agent's in the same folder. None for
/// any other program: codex picks its own thread id.
pub(crate) fn launch_line(inner: &Inner, identity: Option<&Identity>, command: &str) -> Option<(String, String)> {
    let id = sessions::new_uuid();
    Some((fresh_line(inner, identity, command, &id)?, id))
}

/// Moves the agent transcripts of `chats` from where the agent filed them for working folder `from` to where it files them for
/// `to`, so a chat whose folder changes still resumes. claude and pi key a transcript by folder; codex finds threads by id and
/// needs nothing. A chat with no transcript is skipped. A transcript already at the destination is an error naming the file,
/// and nothing is overwritten.
pub(crate) fn carry_transcripts(inner: &Arc<Inner>, chats: &[Session], from: &Path, to: &Path) -> Result<(), RpcError> {
    let mut held = Vec::new();
    for chat in chats {
        let Some(id) = chat.agent_session_id.clone() else { continue };
        let command = agent_command(inner, chat)?;
        if let Some(agent) = Agent::stored(agent_identity(chat, &command).as_ref()) {
            held.push((agent, id));
        }
    }
    carry_files(&held, |agent| agent.adapter().store(inner), from, to)
}

fn carry_files(held: &[(Agent, String)], store_of: impl Fn(Agent) -> Option<Box<dyn TranscriptStore>>, from: &Path, to: &Path) -> Result<(), RpcError> {
    let from_text = from.to_string_lossy();
    for (agent, id) in held {
        let Some(store) = store_of(*agent) else { continue };
        let Some(folder) = store.folder(to) else { continue };
        let Some(file) = store.file(&from_text, id) else { continue };
        let target = folder.join(file.file_name().expect("a transcript file has a name"));
        if target == file {
            continue;
        }
        let unavailable = |what: &str, e: &dyn std::fmt::Display| RpcError::new(ErrorKind::Unavailable, format!("cannot {what}: {e}"));
        if target.exists() {
            return Err(RpcError::new(ErrorKind::Conflict, format!("{} already exists; nothing was moved over it", target.display())));
        }
        std::fs::create_dir_all(&folder).map_err(|e| unavailable(&format!("make {}", folder.display()), &e))?;
        std::fs::rename(&file, &target).map_err(|e| unavailable(&format!("move {}", file.display()), &e))?;
    }
    Ok(())
}

/// Where the agent `identity` names keeps its conversations, when ktrlr can read them.
pub(crate) fn store_of(inner: &Inner, identity: Option<&Identity>) -> Option<Box<dyn TranscriptStore>> {
    Agent::stored(identity)?.adapter().store(inner)
}

/// Every conversation id a session record names: its main agent's, its extra agents' and the ones a chat filed per
/// agent. A conversation one of them names is not free for another agent to take.
pub(crate) fn recorded_ids(sessions: &[Session]) -> Vec<String> {
    let text = |value: &Value| value.as_str().map(str::to_owned);
    sessions
        .iter()
        .flat_map(|session| {
            let extras = session.props.get(CONVERSATIONS_PROP).and_then(Value::as_object).into_iter().flatten().filter_map(|(_, entry)| entry.get(SLOT_ID_FIELD).and_then(text));
            let filed = session.props.get(crate::chats::FILED_IDS_PROP).and_then(Value::as_object).into_iter().flatten().filter_map(|(_, id)| text(id));
            session.agent_session_id.clone().into_iter().chain(extras).chain(filed)
        })
        .collect()
}

/// Forgets the command a chat's own agent kept for the conversation view when it is another agent's than `identity`,
/// which the workspace's command runs now: the view would start the old agent on the new one's conversation.
pub(crate) fn drop_stale_runs(props: &mut Map<String, Value>, command: &str, identity: Option<&Identity>) {
    let Some((kept, kept_identity)) = kept_runs(props) else { return };
    let same = match (&kept_identity, identity) {
        (Some(kept), Some(now)) => kept.driver == now.driver,
        _ => program(&kept) == program(command),
    };
    if !same {
        swap::AGENT_CHOICE_PROPS.iter().for_each(|prop| drop(props.remove(*prop)));
    }
}

/// Whether the agent keeps conversation `id` on disk, so a new process can resume it.
/// Whether the agent `identity` names wrote conversation `id` in `folder`. None when ktrlr cannot read its store.
pub(crate) fn conversation_written(inner: &Inner, identity: &Identity, folder: Option<&str>, id: &str) -> Option<bool> {
    Some(Agent::stored(Some(identity))?.adapter().store(inner)?.has(folder, id))
}

fn has_transcript(inner: &Inner, session: &Session, agent: Agent, id: &str) -> bool {
    // Without a folder to look in the store cannot tell, and a wrong "absent" abandons a real conversation. An id the
    // agent names itself is not the conversation's until the agent's record of it exists.
    match agent.adapter().store(inner) {
        Some(store) => store.has(Some(&session.path), id),
        None => !agent.adapter().names_own_thread(),
    }
}

/// The conversation `terminal` names, refusing one that is not in the conversation view.
fn conversation_session(inner: &Arc<Inner>, reference: &str, terminal: Option<&str>) -> Result<(Slot, Agent), RpcError> {
    let session = resolve(&inner.state(), reference)?;
    let command = agent_command(inner, &session)?;
    let slot = slot(inner, &session, terminal, command)?;
    if AgentView::of(&slot.session.props) != AgentView::Conversation {
        let flag = slot.key.terminal.as_ref().map_or_else(String::new, |name| format!(" --terminal {name}"));
        return Err(RpcError::new(ErrorKind::Conflict, format!("session {} shows this agent in a terminal", session.id))
            .hint(format!("switch it first: ktrl conversation switch {} conversation{flag}", session.id)));
    }
    if session.state != SessionState::Active {
        return Err(RpcError::new(ErrorKind::Conflict, format!("session {} is not active; start it first", session.id)));
    }
    let agent = slot.agent().ok_or_else(|| RpcError::new(ErrorKind::Invalid, format!("session {} runs {}, which has no conversation view yet", session.id, slot.program())))?;
    Ok((slot, agent))
}

fn send(inner: &Arc<Inner>, input: ConversationSendIn) -> Result<ConversationView, RpcError> {
    if input.start && resolve(&inner.state(), &input.session)?.state == SessionState::Stopped {
        agent_sessions::start(inner, &input.session)?;
    }
    let (slot, agent) = conversation_session(inner, &input.session, input.terminal.as_deref())?;
    let attachments = Attachments::of(&input.attachments)?;
    load(inner, &slot, agent)?;
    let stdin = ensure_process(inner, &slot, agent)?;
    let records = {
        let mut state = inner.state();
        // Unique across daemons: a hosted agent outlives the daemon that started it, and the next daemon replays the
        // earlier daemon's messages (`host::Link::note`). A counter that starts again at 1 gave a new message the id of
        // a replayed one, and the transcript kept the old item in its place.
        let id = format!("local-{}", sessions::new_uuid());
        let conversation = entry(&mut state, &slot.key, agent);
        compact(inner, &slot, agent, conversation);
        let now = now_ms();
        // The bubble shows the person's words and a thumbnail per image; the files that are not images show as the
        // paths the agent got.
        let images: Vec<_> = attachments.images.iter().map(|path| conversation.transcript.images.file(path)).collect();
        let shown = attachments.files_in_text(&input.text);
        // A skill or the agent's own command must stay the message's start, so runs wait for a plain message.
        let plain = !skills::runs_skill(&conversation.commands, &shown) && !skills::runs_command(&conversation.commands, &shown);
        // A typed skill shows as the skill's row, as the transcript file has it; its Markdown comes only from the file.
        let item = if images.is_empty() && skills::runs_skill(&conversation.commands, &shown) {
            conversation.transcript.entry(&id, || Item { started_at: Some(now), ended_at: Some(now), ..skills::item(&id, &shown, "") }).clone()
        } else if images.is_empty() && skills::runs_command(&conversation.commands, &shown) {
            // The agent's own command is no message to it: it shows as a command row, which its output fills.
            conversation.transcript.entry(&id, || Item { started_at: Some(now), ended_at: Some(now), ..skills::command_item(&id, &shown) }).clone()
        } else {
            conversation.transcript.entry(&id, || Item { text: shown, started_at: Some(now), ended_at: Some(now), images, ..adapter::item(id.clone(), ItemKind::User) }).clone()
        };
        // A message sent while a turn runs joins it as a follow-up, so the turn keeps its start.
        if !matches!(conversation.status, ConversationStatus::Working | ConversationStatus::Blocked) || conversation.turn_started_at.is_none() {
            conversation.turn_started_at = Some(now);
        }
        conversation.status = ConversationStatus::Working;
        conversation.error = None;
        conversation.refresh_activity();
        let text =
            if plain && !conversation.pending_shell.is_empty() { format!("{}{}", shell::for_agent(agent, &std::mem::take(&mut conversation.pending_shell)), input.text) } else { input.text.clone() };
        let records = conversation.driver.as_mut().map(|d| d.send(&text, &attachments)).unwrap_or_default();
        if let Some(link) = conversation.process.as_ref().and_then(|p| p.host.as_ref()) {
            link.note(&item);
        }
        publish_item(&mut state, &slot.key, &item);
        publish_changed(&mut state, &slot.key);
        records
    };
    for record in &records {
        write_record(&stdin, record)?;
    }
    Ok(view_of(&inner.state(), &slot.key, &slot.session, agent.as_str(), false))
}

/// Writes an attachment's bytes in the attachments folder of this machine's data home, for `conversation.send` to name.
/// It needs the session to exist but not to be in the conversation view, so a file can be put there first.
fn attach(inner: &Arc<Inner>, input: ConversationAttachIn) -> Result<ConversationAttached, RpcError> {
    let session = resolve(&inner.state(), &input.session)?;
    let part = attachments::Part { name: &input.name, data: &input.data, append: input.append.as_deref(), unpack: input.unpack };
    attachments::store(&attachments_folder(inner), &session.id, &session.machine, part)
}

/// The session's own folder is the one its agent runs in, so `@path` means the same file to the agent.
fn list_files(inner: &Arc<Inner>, input: ConversationFilesIn) -> Result<ConversationFilesOut, RpcError> {
    let session = resolve(&inner.state(), &input.session)?;
    let (files, truncated) = files::find(&session.path, &input.query, input.limit as usize);
    Ok(ConversationFilesOut { session: session.id, machine: session.machine, files, truncated })
}

fn attachments_folder(inner: &Inner) -> std::path::PathBuf {
    inner.options.paths.data_home.join("attachments")
}

/// Removes the files `conversation.attach` stored for a session, when the session goes. The transcript keeps their
/// paths, but nothing reads them again once the session is deleted.
pub(crate) fn delete_attachments(inner: &Inner, session: &str) {
    attachments::remove(&attachments_folder(inner), session);
}

/// Text for a session's agent, delivered to its conversation process when that agent shows in the conversation view:
/// it has no terminal to type into. `terminal` picks the agent: absent, `agent` or the main agent's name for the main
/// one, an extra agent terminal's name for that one. None when the text should go to a terminal instead (the agent is
/// in the terminal view, or `terminal` names a terminal that is no agent's). The address it answers is the
/// conversation's (`conversation/<id>`, `conversation/<id>/<terminal>` for an extra), and the turn is the count of
/// messages sent so far.
pub(crate) fn deliver(inner: &Arc<Inner>, reference: &str, terminal: Option<&str>, text: &str, options: &SendText) -> Result<Option<SentOut>, RpcError> {
    let Some(slot) = agent_in_view(inner, reference, terminal)? else { return Ok(None) };
    let status = |state: &State| state.conversations.by_key.get(&slot.key).map_or(ConversationStatus::Stopped, |c| c.status);
    let before = status(&inner.state());
    let session = &slot.session;
    if before == ConversationStatus::Blocked && !options.force {
        return Err(
            RpcError::new(ErrorKind::Conflict, format!("the agent of session {} is waiting on an approval; nothing sent", session.id)).hint("answer it in the conversation view, or pass force")
        );
    }
    if let Some(wanted) = options.only_if.as_deref() {
        let word = before.session_status().unwrap_or("idle");
        if word != wanted {
            return Err(RpcError::new(ErrorKind::Conflict, format!("the agent of session {} is {word}, not {wanted}; nothing sent", session.id)));
        }
    }
    send(inner, ConversationSendIn { session: session.id.clone(), terminal: slot.key.terminal.clone(), agent: None, text: text.to_owned(), attachments: Vec::new(), start: false })?;
    if options.wait {
        let deadline = Instant::now() + Duration::from_secs_f64(options.timeout.unwrap_or(DEFAULT_WAIT_S));
        while matches!(status(&inner.state()), ConversationStatus::Working | ConversationStatus::Starting) && Instant::now() < deadline {
            std::thread::sleep(WAIT_POLL);
        }
    }
    Ok(Some(sent_to(&inner.state(), &slot.key)))
}

/// Keys for an agent in the conversation view. Only an interrupt (esc or ctrl+c) means anything there.
pub(crate) fn deliver_keys(inner: &Arc<Inner>, reference: &str, terminal: Option<&str>, keys: &[String]) -> Result<Option<SentOut>, RpcError> {
    let Some(slot) = agent_in_view(inner, reference, terminal)? else { return Ok(None) };
    if !keys.iter().all(|k| matches!(k.as_str(), "esc" | "escape" | "ctrl+c")) {
        return Err(RpcError::new(ErrorKind::Invalid, format!("session {} shows this agent in the conversation view, which takes text, not keys", slot.session.id))
            .hint("send text, or switch it back: ktrl conversation switch <session> terminal"));
    }
    interrupt(inner, &slot.key.session, slot.key.terminal.as_deref())?;
    Ok(Some(sent_to(&inner.state(), &slot.key)))
}

const DEFAULT_WAIT_S: f64 = 180.0;
const WAIT_POLL: Duration = Duration::from_millis(100);

/// The conversation `terminal` names, when it shows in the conversation view.
fn agent_in_view(inner: &Arc<Inner>, reference: &str, terminal: Option<&str>) -> Result<Option<Slot>, RpcError> {
    let session = resolve(&inner.state(), reference)?;
    let extras = session.props.get(CONVERSATIONS_PROP).and_then(Value::as_object).is_some_and(|m| !m.is_empty());
    if AgentView::of(&session.props) != AgentView::Conversation && !extras {
        return Ok(None);
    }
    let command = agent_command(inner, &session)?;
    let slot = match slot(inner, &session, terminal, command) {
        Ok(slot) => slot,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if slot.agent().is_none() {
        return Ok(None);
    }
    Ok((AgentView::of(&slot.session.props) == AgentView::Conversation).then_some(slot))
}

fn sent_to(state: &State, key: &ConvKey) -> SentOut {
    let conversation = state.conversations.by_key.get(key);
    let turn = conversation.map_or(0, |c| c.transcript.items.iter().filter(|i| i.kind == ItemKind::User).count() as u64);
    let status = conversation.and_then(|c| c.status.session_status()).map(str::to_owned);
    SentOut { address: key.address(), turn, status }
}

fn answer(inner: &Arc<Inner>, input: ConversationAnswerIn) -> Result<ConversationView, RpcError> {
    let (slot, agent) = conversation_session(inner, &input.session, input.terminal.as_deref())?;
    let session = &slot.session;
    if let Some(mode) = &input.mode {
        if !agent.adapter().sets_mode_live() {
            return Err(RpcError::new(ErrorKind::Invalid, format!("{} takes no mode with an answer", agent.as_str())).hint("set it with conversation.mode after the answer"));
        }
        check_mode(entry(&mut inner.state(), &slot.key, agent), agent, mode)?;
        if !(input.allow || input.answers.is_some()) {
            return Err(RpcError::new(ErrorKind::Invalid, "mode goes with allow"));
        }
    }
    let (stdin, record) = {
        let mut state = inner.state();
        let conversation = entry(&mut state, &slot.key, agent);
        let Some(held) = conversation.asking.remove(&input.request) else {
            return Err(RpcError::new(ErrorKind::NotFound, format!("no tool of session {} waits on request {}", session.id, input.request)));
        };
        let (Some(stdin), Some(driver)) = (conversation.process.as_ref().map(|p| Arc::clone(&p.stdin)), conversation.driver.as_ref()) else {
            return Err(RpcError::new(ErrorKind::Conflict, format!("the agent of session {} is not running", session.id)));
        };
        let allow = input.allow || input.answers.is_some();
        let record = driver.answer(&input.request, &held, allow, input.message.as_deref(), input.answers.as_ref(), input.mode.as_deref());
        let changed = conversation.transcript.items.iter_mut().find(|i| i.tool.as_ref().is_some_and(|t| t.request.as_deref() == Some(input.request.as_str()))).map(|item| {
            let tool = item.tool.as_mut().expect("found by its tool");
            tool.request = None;
            tool.status = if allow { ToolStatus::Running } else { ToolStatus::Denied };
            stamp(item, now_ms());
            item.clone()
        });
        conversation.status = if conversation.asking.is_empty() { ConversationStatus::Working } else { ConversationStatus::Blocked };
        conversation.refresh_activity();
        if let Some(item) = changed {
            publish_item(&mut state, &slot.key, &item);
        }
        publish_changed(&mut state, &slot.key);
        (stdin, record)
    };
    write_record(&stdin, &record)?;
    if let Some(mode) = input.mode {
        update_slot(inner, &slot.key, move |props, _| drop(props.insert(MODE_PROP.to_owned(), Value::String(mode))))?;
        let session = as_slot(&resolve(&inner.state(), &session.id)?, &slot.key);
        let mut state = inner.state();
        publish_changed(&mut state, &slot.key);
        return Ok(view_of(&state, &slot.key, &session, agent.as_str(), false));
    }
    Ok(view_of(&inner.state(), &slot.key, session, agent.as_str(), false))
}

fn interrupt(inner: &Arc<Inner>, reference: &str, terminal: Option<&str>) -> Result<ConversationView, RpcError> {
    let (slot, agent) = conversation_session(inner, reference, terminal)?;
    let pending = {
        let mut state = inner.state();
        let conversation = entry(&mut state, &slot.key, agent);
        if let Some(running) = &conversation.shell {
            shell::stop(running);
            return Ok(view_of(&state, &slot.key, &slot.session, agent.as_str(), false));
        }
        conversation.process.as_ref().map(|p| Arc::clone(&p.stdin)).zip(conversation.driver.as_mut().map(|d| d.interrupt()))
    };
    if let Some((stdin, records)) = pending {
        for record in &records {
            write_record(&stdin, record)?;
        }
    }
    Ok(view_of(&inner.state(), &slot.key, &slot.session, agent.as_str(), false))
}

/// Stores `value` as conversation `key`'s prop `prop` (removes it for none) and tells the view, when it moved.
fn keep_prop(inner: &Arc<Inner>, key: &ConvKey, prop: &'static str, value: Option<&str>) {
    if inner.state().sessions.get(&key.session).is_ok_and(|s| as_slot(&s, key).props.get(prop).and_then(Value::as_str) == value) {
        return;
    }
    let value = value.map(|v| Value::String(v.to_owned()));
    let stored = update_slot(inner, key, move |props, _| match value {
        Some(value) => drop(props.insert(prop.to_owned(), value)),
        None => drop(props.remove(prop)),
    });
    if let Err(e) = stored {
        tracing::warn!(session = key.session, "cannot keep the agent's {prop}: {}", e.message);
        return;
    }
    publish_changed(&mut inner.state(), key);
}

/// The permission modes of `agent` in `conversation`: its adapter's fixed list, else the ones the running agent named.
fn mode_list(conversation: &Conversation, agent: Agent) -> Vec<ModeInfo> {
    let fixed = agent.adapter().mode_info();
    if fixed.is_empty() { conversation.modes.clone() } else { fixed }
}

/// Refuses `mode` when it is not one of the conversation's modes.
fn check_mode(conversation: &Conversation, agent: Agent, mode: &str) -> Result<(), RpcError> {
    let modes = mode_list(conversation, agent);
    if modes.is_empty() {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{} has no permission modes", agent.as_str())));
    }
    if !modes.iter().any(|m| m.value == mode) {
        let names: Vec<&str> = modes.iter().map(|m| m.value.as_str()).collect();
        return Err(RpcError::new(ErrorKind::Invalid, format!("{} has no mode {mode}", agent.as_str())).hint(format!("one of: {}", names.join(", "))));
    }
    Ok(())
}

/// Takes what the agent said about its models into the conversation; whether the view changed.
fn keep_news(conversation: &mut Conversation, news: ModelNews) -> bool {
    let mut moved = false;
    if let Some(models) = news.models {
        conversation.models = models;
        moved = true;
    }
    if let Some(commands) = news.commands {
        conversation.commands = commands;
        moved = true;
    }
    if let Some(modes) = news.modes {
        conversation.modes = modes;
        moved = true;
    }
    for (seen, new) in [(&mut conversation.seen_model, news.model), (&mut conversation.seen_effort, news.effort)] {
        if new.is_some() && *seen != new {
            *seen = new;
            moved = true;
        }
    }
    if news.context_cleared && conversation.context_used.is_some() {
        conversation.context_used = None;
        moved = true;
    }
    for (seen, new) in [(&mut conversation.context_used, news.context_used), (&mut conversation.context_window, news.context_window)] {
        if new.is_some() && *seen != new {
            *seen = new;
            moved = true;
        }
    }
    moved
}

fn set_mode(inner: &Arc<Inner>, input: ConversationModeIn) -> Result<ConversationView, RpcError> {
    let (slot, agent) = conversation_session(inner, &input.session, input.terminal.as_deref())?;
    let session = &slot.session;
    let (live, stopped) = {
        let mut state = inner.state();
        let conversation = entry(&mut state, &slot.key, agent);
        check_mode(conversation, agent, &input.mode)?;
        conversation.error = None;
        conversation.mode_before = mode_of(session).map(str::to_owned);
        if agent.adapter().sets_mode_live() {
            let stdin = conversation.process.as_ref().map(|p| Arc::clone(&p.stdin));
            (stdin.zip(conversation.driver.as_mut().map(|d| d.set_mode(&input.mode))), None)
        } else {
            // codex takes its approval policy and sandbox when the thread opens, so the mode needs a new process.
            if in_turn(conversation.status) {
                return Err(RpcError::new(ErrorKind::Conflict, format!("the agent of session {} is working", session.id)).hint("change the mode when its turn ends"));
            }
            let process = conversation.process.take();
            if process.is_some() {
                conversation.driver = None;
                conversation.status = ConversationStatus::Stopped;
                conversation.asking.clear();
            }
            (None, process)
        }
    };
    stop_process(stopped);
    let value = Value::String(input.mode.clone());
    update_slot(inner, &slot.key, move |props, _| drop(props.insert(MODE_PROP.to_owned(), value)))?;
    if let Some((stdin, records)) = live {
        for record in &records {
            write_record(&stdin, record)?;
        }
    }
    let session = as_slot(&resolve(&inner.state(), &session.id)?, &slot.key);
    let mut state = inner.state();
    publish_changed(&mut state, &slot.key);
    Ok(view_of(&state, &slot.key, &session, agent.as_str(), false))
}

/// Whether `model` and `effort` are options the agent lists. With no list yet the CLI judges, so a bad name fails at its
/// next launch with its own words.
fn check_choice(agent: Agent, models: &[ModelChoice], current: Option<&str>, model: Option<&str>, effort: Option<&str>) -> Result<(), RpcError> {
    if models.is_empty() {
        return Ok(());
    }
    let named = |name: &str| models.iter().find(|m| m.value == name || m.resolved.as_deref() == Some(name));
    let chosen = match model {
        Some(model) => Some(named(model).ok_or_else(|| {
            RpcError::new(ErrorKind::Invalid, format!("{} has no model {model}", agent.as_str())).hint(format!("one of: {}", models.iter().map(|m| m.value.as_str()).collect::<Vec<_>>().join(", ")))
        })?),
        None => current.and_then(named),
    };
    match (effort, chosen) {
        (Some(effort), Some(chosen)) if !chosen.efforts.iter().any(|e| e == effort) => {
            let hint = if chosen.efforts.is_empty() { format!("{} has no effort levels", chosen.value) } else { format!("one of: {}", chosen.efforts.join(", ")) };
            Err(RpcError::new(ErrorKind::Invalid, format!("{} does not take effort {effort}", chosen.value)).hint(hint))
        }
        _ => Ok(()),
    }
}

fn set_model(inner: &Arc<Inner>, input: ConversationModelIn) -> Result<ConversationView, RpcError> {
    let (slot, agent) = conversation_session(inner, &input.session, input.terminal.as_deref())?;
    let session = &slot.session;
    let (model, effort) = (input.model.as_deref(), input.effort.as_deref());
    let settings = settings_of(session);
    let (stdin, stopped, records, effort_prop) = {
        let mut state = inner.state();
        let conversation = entry(&mut state, &slot.key, agent);
        let current = settings.model.or(conversation.seen_model.as_deref());
        check_choice(agent, &conversation.models, current, model, effort)?;
        // claude takes an effort only at launch, so a changed one needs a new process. The relaunch has the model too.
        let restart = agent.adapter().effort_needs_restart() && effort.is_some_and(|e| settings.effort.or(conversation.seen_effort.as_deref()) != Some(e)) && conversation.process.is_some();
        if restart && in_turn(conversation.status) {
            return Err(RpcError::new(ErrorKind::Conflict, format!("the agent of session {} is working", session.id)).hint("change the effort when its turn ends"));
        }
        if restart {
            stop_hook_conflict(conversation, &session.id, "a new effort", "change the effort after the hook answers")?;
        }
        conversation.error = None;
        conversation.model_before = settings.model.map(str::to_owned);
        let stopped = restart.then(|| conversation.process.take()).flatten();
        if stopped.is_some() {
            conversation.driver = None;
            conversation.status = ConversationStatus::Stopped;
            conversation.asking.clear();
            conversation.end_turn();
        }
        let stdin = conversation.process.as_ref().map(|p| Arc::clone(&p.stdin));
        let records = conversation.driver.as_mut().map(|d| d.choose(model, effort)).unwrap_or_default();
        // A new model may not take the effort the session had; the agent would refuse or clamp it.
        let keeps = |level: &str| model.and_then(|m| conversation.models.iter().find(|c| c.value == m)).is_none_or(|c| c.efforts.iter().any(|e| e == level));
        let effort_prop = match (effort, settings.effort) {
            (Some(effort), _) => Some(Some(effort.to_owned())),
            (None, Some(old)) if !keeps(old) => Some(None),
            _ => None,
        };
        (stdin, stopped, records, effort_prop)
    };
    stop_process(stopped);
    let (model_value, effort_value) = (model.map(str::to_owned), effort_prop);
    update_slot(inner, &slot.key, move |props, _| {
        if let Some(model) = model_value {
            props.insert(MODEL_PROP.to_owned(), Value::String(model));
        }
        match effort_value {
            Some(Some(effort)) => drop(props.insert(EFFORT_PROP.to_owned(), Value::String(effort))),
            Some(None) => drop(props.remove(EFFORT_PROP)),
            None => {}
        }
    })?;
    if let Some(stdin) = stdin {
        for record in &records {
            write_record(&stdin, record)?;
        }
    }
    let session = as_slot(&resolve(&inner.state(), &session.id)?, &slot.key);
    let mut state = inner.state();
    publish_changed(&mut state, &slot.key);
    Ok(view_of(&state, &slot.key, &session, agent.as_str(), false))
}

fn write_record(stdin: &Mutex<Box<dyn Write + Send>>, record: &Value) -> Result<(), RpcError> {
    let mut line = serde_json::to_vec(record).expect("a record is JSON");
    line.push(b'\n');
    let mut stdin = lock(stdin);
    stdin.write_all(&line).and_then(|()| stdin.flush()).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("the agent's process does not take input: {e}")))
}

/// The running process's stdin, starting the process when none runs.
fn ensure_process(inner: &Arc<Inner>, slot: &Slot, agent: Agent) -> Result<Input, RpcError> {
    let (key, session, command) = (&slot.key, &slot.session, slot.command.as_str());
    if let Some(stdin) = inner.state().conversations.by_key.get(key).and_then(|c| c.process.as_ref().map(|p| Arc::clone(&p.stdin))) {
        return Ok(stdin);
    }
    // The caller checked the session before a stop landed: a stopped session's agent must not start behind the stop.
    if let Ok(stored) = inner.state().sessions.get(&key.session)
        && !matches!(stored.state, SessionState::Active | SessionState::Creating)
    {
        return Err(agent_sessions::wrong_state(&stored));
    }
    crate::agent_trust::trust_for_claude(inner, slot.identity.as_ref(), std::path::Path::new(&session.path));
    let settings = settings_of(session);
    // Before `launch`, which may give the slot a new conversation id: the mark is of the transcript the view read.
    let history = history_mark(inner, slot, agent);
    let (line, mut driver) = agent.adapter().launch(inner, slot, &settings)?;
    let line = crate::agent_wrappers::launch(inner, slot.identity.as_ref(), Path::new(&session.path), &line)?;
    let opening = driver.start();
    tracing::info!(
        session = %session.id,
        terminal = key.terminal.as_deref().unwrap_or("main"),
        program = %slot.program(),
        conversation = session.agent_session_id.as_deref().unwrap_or("-"),
        view = "conversation",
        "agent launched"
    );
    let argv = agent_sessions::command_argv(&agent_sessions::login_shell(), &line);
    let name = slot.agent_name();
    // The token is of this start: a process that began earlier holds one that no longer verifies.
    let token = agent_sessions::issue_agent_token(inner, &session.id, &name)
        .map_err(|e| tracing::warn!(session = %session.id, agent = %name, error = %e.message, "cannot give the agent its own token; it starts without one"))
        .ok();
    let prepare = |cmd: &mut Command| {
        cmd.current_dir(&session.path);
        cmd.envs(agent_env(inner, session, Some(&name)));
        cmd.envs(token.as_ref().map(|token| ("KTRLR_TOKEN", token.as_str())));
        cmd.envs(crate::plugin_bindings::session_env(inner, session));
    };
    let cannot_start = |e: std::io::Error| RpcError::new(ErrorKind::Unavailable, format!("cannot start {}: {e}", program(command)));
    let generation = GENERATION.fetch_add(1, Ordering::Relaxed);
    let (stdin, process, reader): (Input, Process, Box<dyn FnOnce() + Send>) = if host::hosts(agent) {
        let started = host::start(inner, key, agent, &argv, history, prepare).map_err(cannot_start)?;
        let stdin: Input = Arc::new(Mutex::new(Box::new(started.stdin)));
        let (reader, reader_key, pid, link) = (Arc::clone(inner), key.clone(), started.pid, started.link);
        let process = Process { stdin: Arc::clone(&stdin), child: None, pid, generation, host: Some(link.clone()) };
        (stdin, process, Box::new(move || host::tail(&reader, &reader_key, generation, &link, pid, None)))
    } else {
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        prepare(&mut cmd);
        group::own_group(&mut cmd);
        let mut child = spawn::spawn(&mut cmd).map_err(cannot_start)?;
        let pid = child.id();
        inner.conversation_groups.add(pid);
        let stdin: Input = Arc::new(Mutex::new(Box::new(child.stdin.take().expect("stdin is piped"))));
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        let child = Arc::new(Mutex::new(child));
        let tail = Arc::new(Mutex::new(String::new()));
        {
            let tail = Arc::clone(&tail);
            std::thread::Builder::new().name("conversation-stderr".into()).spawn(move || read_stderr(stderr, &tail)).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))?;
        }
        let process = Process { stdin: Arc::clone(&stdin), child: Some(Arc::clone(&child)), pid, generation, host: None };
        let (reader, reader_key) = (Arc::clone(inner), key.clone());
        (stdin, process, Box::new(move || read_stdout(&reader, &reader_key, generation, stdout, &child, &tail)))
    };
    {
        let mut state = inner.state();
        let conversation = entry(&mut state, key, agent);
        conversation.process = Some(process);
        conversation.driver = Some(driver);
        conversation.status = ConversationStatus::Starting;
        conversation.asking.clear();
        conversation.replaying = false;
        conversation.refresh_activity();
    }
    for record in &opening {
        write_record(&stdin, record)?;
    }
    std::thread::Builder::new().name("conversation".into()).spawn(reader).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))?;
    Ok(stdin)
}

/// The conversation id the slot's transcript has now and that file's length, for a hosted agent's reattach. No length
/// for an agent whose process answers its history (codex): the replay of its log brings that back.
fn history_mark(inner: &Inner, slot: &Slot, agent: Agent) -> (Option<String>, u64) {
    let Some(id) = slot.session.agent_session_id.clone() else { return (None, 0) };
    if agent.adapter().history_from_process() {
        return (Some(id), 0);
    }
    let len = agent.adapter().store(inner).and_then(|store| store.file(&slot.session.path, &id)).and_then(|file| std::fs::metadata(file).ok()).map_or(0, |m| m.len());
    (Some(id), len)
}

/// Before an idle send to a hosted agent whose fold is at rest, moves where a later reattach starts its replay up to
/// here (`host::Link::compact`), so a long-lived agent's restart does not replay its whole log. At a send, not at the
/// turn's end: by now the agent has written the last turn to its transcript, which the reattach reads up to here.
fn compact(inner: &Arc<Inner>, slot: &Slot, agent: Agent, conversation: &Conversation) {
    let at_rest = conversation.status == ConversationStatus::Idle && !conversation.replaying && conversation.driver.as_ref().is_some_and(|d| d.at_rest());
    let Some(link) = conversation.process.as_ref().and_then(|p| p.host.as_ref()).filter(|_| at_rest) else { return };
    let kept = host::Kept {
        models: conversation.models.clone(),
        commands: conversation.commands.clone(),
        modes: conversation.modes.clone(),
        seen_model: conversation.seen_model.clone(),
        seen_effort: conversation.seen_effort.clone(),
        context_used: conversation.context_used,
        context_window: conversation.context_window,
    };
    link.compact(history_mark(inner, slot, agent), &kept, inner.options.conversation_compact_after);
}

/// Takes over a hosted agent an earlier daemon started: its conversation gets the history up to where the process
/// started, then a replay of everything the process said, then its live records.
fn reattach(inner: &Arc<Inner>, found: host::Found) -> Result<(), String> {
    let meta = &found.meta;
    let agent = Agent::named(&meta.agent).ok_or_else(|| format!("no agent named {}", meta.agent))?;
    let session = resolve(&inner.state(), &meta.session).map_err(|e| e.message)?;
    // A stopped session runs no agent: one its stop missed must not bring the conversation back (t-f9lcdv8o).
    if session.state != SessionState::Active {
        return Err(format!("its session is {}", session.state.as_str()));
    }
    let command = agent_command(inner, &session).map_err(|e| e.message)?;
    let slot = slot(inner, &session, meta.terminal.as_deref(), command).map_err(|e| e.message)?;
    if slot.key.terminal != meta.terminal {
        return Err("the conversation's agent changed".to_owned());
    }
    let driver = agent.adapter().reattach_fold(inner, &slot, &settings_of(&slot.session)).map_err(|e| e.message)?;
    let generation = GENERATION.fetch_add(1, Ordering::Relaxed);
    let stdin: Input = Arc::new(Mutex::new(Box::new(found.stdin)));
    {
        let mut state = inner.state();
        let conversation = entry(&mut state, &slot.key, agent);
        conversation.process = Some(Process { stdin, child: None, pid: meta.pid, generation, host: Some(found.link.clone()) });
        conversation.driver = Some(driver);
        conversation.status = ConversationStatus::Starting;
        conversation.asking.clear();
        // The view finds it loaded: the history and the replay below fill it, and a second process never starts.
        conversation.loaded = true;
        conversation.history_read = true;
        conversation.replaying = true;
        conversation.replay_clock = 0;
        if let Some(kept) = host::read_kept(&found.link.dir).filter(|_| meta.replay_from > 0) {
            conversation.models = kept.models;
            conversation.commands = kept.commands;
            conversation.modes = kept.modes;
            conversation.seen_model = kept.seen_model;
            conversation.seen_effort = kept.seen_effort;
            conversation.context_used = kept.context_used;
            conversation.context_window = kept.context_window;
        }
    }
    let (reader, (pid, link, replay_to)) = (Arc::clone(inner), (meta.pid, found.link.clone(), found.replay_to));
    let held = (slot.session.agent_session_id == meta.history_id).then_some(meta.history_len);
    std::thread::Builder::new()
        .name("conversation".into())
        .spawn(move || {
            let mut transcript = match held {
                Some(len) if len > 0 => agent.adapter().read_history_prefix(&reader, &slot, len).unwrap_or_else(|e| {
                    tracing::warn!(session = %slot.session.id, agent = agent.adapter().name(), "cannot read the conversation's history: {e}");
                    Transcript::default()
                }),
                _ => Transcript::default(),
            };
            transcript.items.iter_mut().for_each(|item| adapter::set_tool_kind(agent.adapter(), item));
            if let Some(conversation) = reader.state().conversations.by_key.get_mut(&slot.key).filter(|c| c.process.as_ref().is_some_and(|p| p.generation == generation)) {
                conversation.transcript = transcript;
            }
            host::tail(&reader, &slot.key, generation, &link, pid, Some(replay_to));
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn read_stderr(stderr: impl Read, tail: &Mutex<String>) {
    for line in BufReader::new(stderr).lines().map_while(Result::ok) {
        let mut tail = lock(tail);
        tail.push_str(&line);
        tail.push('\n');
        if tail.len() > STDERR_TAIL {
            let cut = tail.len() - STDERR_TAIL;
            let cut = (cut..tail.len()).find(|i| tail.is_char_boundary(*i)).unwrap_or(tail.len());
            tail.drain(..cut);
        }
    }
}

fn read_stdout(inner: &Arc<Inner>, key: &ConvKey, generation: u64, stdout: impl Read, child: &Mutex<Child>, tail: &Mutex<String>) {
    let mut dropped = 0usize;
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        dropped += usize::from(!apply_line(inner, key, generation, line.as_bytes()));
    }
    // By count only: a line the agent printed is the conversation's, and may quote the person's files.
    if dropped > 0 {
        tracing::info!(conversation = %key.address(), dropped, "the agent printed lines on stdout that are not JSON records");
    }
    let status = lock(child).wait();
    let pid = lock(child).id();
    // The agent ended, but a process it started may still run in its group: end that too.
    group::kill(pid);
    inner.conversation_groups.remove(pid);
    let failed = status.map_or(true, |s| !s.success());
    let tail = lock(tail).trim().to_owned();
    process_ended(inner, key, generation, failed, &tail);
}

/// Applies one line of the agent's stdout. False for a line that is not a JSON record (blank lines aside).
fn apply_line(inner: &Arc<Inner>, key: &ConvKey, generation: u64, line: &[u8]) -> bool {
    match serde_json::from_slice::<Value>(line) {
        Ok(record) => {
            apply(inner, key, generation, &record);
            true
        }
        Err(_) => line.trim_ascii().is_empty(),
    }
}

/// The process of generation `generation` ended; `tail` is the end of what it wrote on stderr.
fn process_ended(inner: &Arc<Inner>, key: &ConvKey, generation: u64, failed: bool, tail: &str) {
    let mut state = inner.state();
    let Some(conversation) = state.conversations.by_key.get_mut(key).filter(|c| c.process.as_ref().is_some_and(|p| p.generation == generation)) else { return };
    conversation.process = None;
    conversation.driver = None;
    conversation.asking.clear();
    conversation.replaying = false;
    let was = conversation.status;
    conversation.status = ConversationStatus::Stopped;
    conversation.end_turn();
    if failed {
        tracing::warn!(session = %key.session, terminal = key.terminal.as_deref().unwrap_or("main"), output = %tail.lines().next().unwrap_or_default(), "a conversation view agent process ended with an error");
    }
    if failed && was != ConversationStatus::Idle {
        conversation.error = Some(if tail.is_empty() { "the agent's process ended".to_owned() } else { tail.to_owned() });
    }
    // A client holds the cut-off rows as they were and may hold one this drops: it takes the whole list again.
    if conversation.end_cut_off_turn(was, now_ms()) {
        publish_restarted(&mut state, key);
    }
    publish_changed(&mut state, key);
}

/// Puts back an item a replay's log does not hold (`host::Link::note`). A person's message starts a turn, as its send did.
fn restore_item(inner: &Arc<Inner>, key: &ConvKey, generation: u64, item: &Item) {
    let mut state = inner.state();
    let Some(conversation) = state.conversations.by_key.get_mut(key).filter(|c| c.process.as_ref().is_some_and(|p| p.generation == generation)) else { return };
    conversation.transcript.entry(&item.id, || item.clone());
    for image in &item.images {
        if let Some(path) = &image.path {
            conversation.transcript.images.keep_file(&image.id, path);
        }
    }
    if let Some(at) = item.started_at {
        conversation.replay_clock = conversation.replay_clock.max(at);
    }
    if item.kind == ItemKind::User {
        if !matches!(conversation.status, ConversationStatus::Working | ConversationStatus::Blocked) || conversation.turn_started_at.is_none() {
            conversation.turn_started_at = item.started_at;
        }
        conversation.status = ConversationStatus::Working;
        conversation.error = None;
    }
}

/// Replays a record an earlier daemon sent the agent (`host::Link::note_sent`): the fold takes back what it set up, and
/// an approval it answered is no longer open.
fn replay_sent(inner: &Arc<Inner>, key: &ConvKey, generation: u64, record: &Value) {
    let mut state = inner.state();
    let Some(conversation) = state.conversations.by_key.get_mut(key).filter(|c| c.process.as_ref().is_some_and(|p| p.generation == generation)) else { return };
    let Some(answered) = conversation.driver.as_mut().and_then(|driver| driver.replay_sent(record)) else { return };
    if conversation.asking.remove(&answered).is_none() {
        return;
    }
    if let Some(tool) = conversation.transcript.items.iter_mut().filter_map(|i| i.tool.as_mut()).find(|t| t.request.as_deref() == Some(answered.as_str())) {
        tool.request = None;
        if tool.status == ToolStatus::Asking {
            tool.status = ToolStatus::Running;
        }
    }
    if conversation.asking.is_empty() && conversation.status == ConversationStatus::Blocked {
        conversation.status = ConversationStatus::Working;
    }
}

/// A reattached conversation replayed what its agent said while no daemon read it: the view gets all of it at once.
fn caught_up(inner: &Arc<Inner>, key: &ConvKey, generation: u64) {
    let mut state = inner.state();
    let Some(conversation) = state.conversations.by_key.get_mut(key).filter(|c| c.process.as_ref().is_some_and(|p| p.generation == generation)) else { return };
    conversation.replaying = false;
    conversation.unsent.clear();
    conversation.refresh_activity();
    publish_restarted(&mut state, key);
    publish_changed(&mut state, key);
}

fn apply(inner: &Arc<Inner>, key: &ConvKey, generation: u64, record: &Value) {
    let session_id = key.session.as_str();
    let mut state = inner.state();
    let Some(conversation) = state.conversations.by_key.get_mut(key).filter(|c| c.process.as_ref().is_some_and(|p| p.generation == generation)) else { return };
    let Some(driver) = conversation.driver.as_mut() else { return };
    let (mut changed, signal, replies) = driver.apply(&mut conversation.transcript, record);
    let restarted = std::mem::take(&mut conversation.transcript.restarted);
    let wall = if conversation.replaying { replayed_at(&mut conversation.replay_clock, record) } else { now_ms() };
    if let Some(agent) = conversation.agent {
        for id in &changed {
            if let Some(item) = conversation.transcript.get_mut(id) {
                adapter::set_tool_kind(agent.adapter(), item);
            }
        }
    }
    let ready_on_record = driver.ready_on_record();
    let mut news = driver.take_news();
    let mut status_moved = false;
    let mut mode_seen = news.mode.take();
    let mut model_seen = None;
    if let Some((refused, message)) = news.refused.take() {
        conversation.error = Some(message);
        match refused {
            Refused::Mode => mode_seen = conversation.mode_before.take(),
            Refused::Model => model_seen = Some(conversation.model_before.take()),
        }
        status_moved = true;
    }
    let mut adopted = news.conversation.take();
    status_moved |= keep_news(conversation, news);
    match signal {
        Signal::TurnDone { error } => {
            for item in conversation.transcript.items.iter_mut().filter(|i| i.streaming) {
                item.streaming = false;
                stamp(item, wall);
                changed.push(item.id.clone());
            }
            conversation.end_turn();
            conversation.status = ConversationStatus::Idle;
            conversation.error = error;
            status_moved = true;
        }
        Signal::Asking { request, tool } => {
            let input = conversation.transcript.get(&tool).and_then(|i| i.tool.as_ref()).map(|t| t.input.clone()).unwrap_or(Value::Null);
            let held = conversation.driver.as_ref().map_or(Value::Null, |d| d.held_for(&request, input));
            conversation.asking.insert(request, held);
            conversation.status = ConversationStatus::Blocked;
            status_moved = true;
        }
        // A process starts with the view, before any turn: a send sets the turn going itself.
        Signal::SessionId(id) => {
            if conversation.status == ConversationStatus::Starting {
                conversation.status = ConversationStatus::Idle;
                status_moved = true;
            }
            adopted = Some(id);
        }
        // A turn nobody sent: the view shows it working until its result, as a terminal does.
        Signal::TurnBegan if conversation.status == ConversationStatus::Idle => {
            conversation.turn_started_at = Some(wall);
            conversation.status = ConversationStatus::Working;
            conversation.error = None;
            status_moved = true;
        }
        Signal::TurnBegan | Signal::None => {
            if ready_on_record && conversation.status == ConversationStatus::Starting {
                conversation.status = ConversationStatus::Idle;
                status_moved = true;
            }
        }
    }
    let replaying = conversation.replaying;
    let stdin = (!replies.is_empty() && !replaying).then(|| conversation.process.as_ref().map(|p| Arc::clone(&p.stdin))).flatten();
    for id in &changed {
        if let Some(item) = conversation.transcript.get_mut(id) {
            stamp(item, wall);
        }
    }
    status_moved |= conversation.refresh_activity();
    let now = Instant::now();
    let (due, held): (Vec<&Item>, Vec<&Item>) = changed
        .iter()
        .filter_map(|id| conversation.transcript.get(id))
        .partition(|item| !item.streaming || conversation.sent_at.get(&item.id).is_none_or(|at| now.duration_since(*at) >= STREAM_PUBLISH));
    let due: Vec<Item> = due.into_iter().cloned().collect();
    let held: Vec<String> = held.into_iter().map(|i| i.id.clone()).collect();
    for item in &due {
        conversation.sent_at.insert(item.id.clone(), now);
        conversation.unsent.remove(&item.id);
    }
    conversation.unsent.extend(held);
    let flush = !replaying && !conversation.unsent.is_empty() && !std::mem::replace(&mut conversation.flush_due, true);
    // A replay publishes nothing until it catches up (`caught_up`).
    if !replaying {
        if restarted {
            publish_restarted(&mut state, key);
        } else {
            for item in &due {
                publish_item(&mut state, key, item);
            }
        }
        if status_moved {
            publish_changed(&mut state, key);
        }
    }
    let stale = adopted.filter(|id| state.sessions.get(session_id).is_ok_and(|s| as_slot(&s, key).agent_session_id.as_deref() != Some(id.as_str())));
    drop(state);
    if let Some(stdin) = stdin {
        for reply in &replies {
            if let Err(e) = write_record(&stdin, reply) {
                tracing::warn!(session = session_id, "cannot answer the agent: {}", e.message);
            }
        }
    }
    if let Some(id) = stale
        && let Err(e) = update_slot(inner, key, move |_, held| *held = Some(id))
    {
        tracing::warn!(session = session_id, "cannot keep the agent's conversation id: {}", e.message);
    }
    if let Some(mode) = mode_seen {
        keep_prop(inner, key, MODE_PROP, Some(&mode));
    }
    if let Some(model) = model_seen {
        keep_prop(inner, key, MODEL_PROP, model.as_deref());
    }
    if flush {
        let (flusher, flush_key) = (Arc::clone(inner), key.clone());
        let spawned = std::thread::Builder::new().name("conversation-flush".into()).spawn(move || {
            std::thread::sleep(STREAM_PUBLISH);
            flush_unsent(&flusher, &flush_key);
        });
        // Without the thread, the held items go out now rather than wait for the item's next change.
        if let Err(e) = spawned {
            tracing::warn!(session = session_id, "cannot schedule the stream flush: {e}");
            flush_unsent(inner, key);
        }
    }
}

/// Sends the streaming items the throttle held back, once their window is over.
fn flush_unsent(inner: &Arc<Inner>, key: &ConvKey) {
    let mut state = inner.state();
    let Some(conversation) = state.conversations.by_key.get_mut(key) else { return };
    conversation.flush_due = false;
    let now = Instant::now();
    let items: Vec<Item> = std::mem::take(&mut conversation.unsent).iter().filter_map(|id| conversation.transcript.get(id)).cloned().collect();
    for item in &items {
        conversation.sent_at.insert(item.id.clone(), now);
    }
    for item in &items {
        publish_item(&mut state, key, item);
    }
}

fn stop_process(process: Option<Process>) {
    let Some(process) = process else { return };
    // A hosted agent's host keeps its input open, so closing ours does not end it: its group gets a signal instead.
    if process.host.is_some() {
        host::end(process.pid);
        return;
    }
    // Closing stdin asks claude to finish; the kill covers a process that does not, and what it started.
    drop(process.stdin);
    let (child, pid) = (process.child, process.pid);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(2));
        group::kill(pid);
        if let Some(child) = child {
            let mut child = lock(&child);
            if matches!(child.try_wait(), Ok(None)) {
                let _ = child.kill();
            }
        }
    });
}

fn image(inner: &Arc<Inner>, input: ConversationImageIn) -> Result<ConversationImage, RpcError> {
    let session = resolve(&inner.state(), &input.session)?;
    let command = agent_command(inner, &session).unwrap_or_default();
    let key = slot(inner, &session, input.terminal.as_deref(), command)?.key;
    let source = inner.state().conversations.by_key.get(&key).and_then(|c| c.transcript.images.source(&input.image));
    let source = source.ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("no image {} in this conversation", input.image)))?;
    let (media_type, data) = source.read().map_err(|e| RpcError::new(ErrorKind::NotFound, e))?;
    Ok(ConversationImage { session: session.id, machine: session.machine, image: input.image, media_type, data })
}

/// The background task call `call` of conversation `key` started.
fn background_task(inner: &Inner, key: &ConvKey, call: &str) -> Result<ktrlr_ops::agent::conversation::BackgroundTask, RpcError> {
    let state = inner.state();
    let item = state.conversations.by_key.get(key).and_then(|c| c.transcript.get(call)).ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("no call {call} in this conversation")))?;
    item.tool.as_ref().and_then(|t| t.background.clone()).ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("call {call} started no background task")))
}

fn task_output(inner: &Arc<Inner>, input: ConversationTaskIn) -> Result<ConversationTaskOutput, RpcError> {
    let session = resolve(&inner.state(), &input.session)?;
    let command = agent_command(inner, &session).unwrap_or_default();
    let key = slot(inner, &session, input.terminal.as_deref(), command)?.key;
    let task = background_task(inner, &key, &input.call)?;
    let file = task.output_file.ok_or_else(|| RpcError::new(ErrorKind::NotFound, "the agent named no output file for this task"))?;
    let read = task_output::read(std::path::Path::new(&file)).map_err(|e| RpcError::new(ErrorKind::NotFound, format!("cannot read {file}: {e}")))?;
    Ok(ConversationTaskOutput { session: session.id, machine: session.machine, call: input.call, output: read.output, bytes: read.bytes, truncated: read.truncated, urls: read.urls })
}

fn task_stop(inner: &Arc<Inner>, input: ConversationTaskIn) -> Result<ConversationView, RpcError> {
    let (slot, agent) = conversation_session(inner, &input.session, input.terminal.as_deref())?;
    let task = background_task(inner, &slot.key, &input.call)?;
    if !task.running() {
        return Ok(view_of(&inner.state(), &slot.key, &slot.session, agent.as_str(), false));
    }
    let (stdin, records) = {
        let mut state = inner.state();
        let conversation = entry(&mut state, &slot.key, agent);
        let stdin = conversation.process.as_ref().map(|p| Arc::clone(&p.stdin));
        let stdin = stdin.ok_or_else(|| RpcError::new(ErrorKind::Invalid, "the agent's process is not running, so its background task ended with it"))?;
        (stdin, conversation.driver.as_mut().map(|d| d.stop_task(&task.id)).unwrap_or_default())
    };
    if records.is_empty() {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{} cannot stop a background task", agent.as_str())));
    }
    for record in &records {
        write_record(&stdin, record)?;
    }
    Ok(view_of(&inner.state(), &slot.key, &slot.session, agent.as_str(), false))
}

/// Stops a session's conversation processes and forgets their items, when the session goes.
pub(crate) fn forget(inner: &Inner, session: &str) {
    inner.state().conversations.forget(session);
    host::end_session(inner, session);
}

/// Stops a session's conversation processes, when the session stops: each running one shows as stopped, with its items.
pub(crate) fn stop_session(inner: &Inner, session: &str) {
    {
        let mut state = inner.state();
        for (key, cut) in state.conversations.stop(session) {
            if cut {
                publish_restarted(&mut state, &key);
            }
            publish_changed(&mut state, &key);
        }
    }
    host::end_session(inner, session);
}

/// Ends an extra agent's conversation: its process, its terminal when one runs, and its `props.conversations` entry.
fn close(inner: &Arc<Inner>, input: ConversationCloseIn) -> Result<ConversationView, RpcError> {
    let session = resolve(&inner.state(), &input.session)?;
    let command = agent_command(inner, &session)?;
    let Some(wanted) = input.terminal.as_deref() else {
        return Err(
            RpcError::new(ErrorKind::Invalid, format!("the main agent of session {} ends with the session", session.id)).hint("stop the session, or switch its agent back with conversation.switch")
        );
    };
    let slot = slot(inner, &session, Some(wanted), command)?;
    let Some(name) = slot.key.terminal.clone() else {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{wanted} is the main agent of session {}, which ends with the session", session.id))
            .hint("stop the session, or switch its agent back with conversation.switch"));
    };
    let agent = inner.state().conversations.by_key.remove(&slot.key).map(|conversation| {
        stop_process(conversation.process);
        conversation.agent
    });
    let live = agent_sessions::live_terminals(inner, &session);
    if let Some(terminal) = agent_sessions::agent_terminal(&live, &name)
        && let Err(e) = inner.terminals.kill(&terminal.address)
        && e.kind() != ErrorKind::NotFound
    {
        tracing::warn!(terminal = %terminal.address, "cannot close the extra agent's terminal: {}", e.message);
    }
    update_record(inner, &session.id, None, |s| {
        let Some(all) = s.props.get_mut(CONVERSATIONS_PROP).and_then(Value::as_object_mut) else { return };
        all.remove(&name);
        if all.is_empty() {
            s.props.remove(CONVERSATIONS_PROP);
        }
    })?;
    let record = resolve(&inner.state(), &session.id)?;
    let terminals = agent_sessions::live_terminals(inner, &record);
    let mut state = inner.state();
    state.live.terminals.insert(record.id.clone(), terminals);
    publish_changed(&mut state, &slot.key);
    Ok(view_of(&state, &slot.key, &as_slot(&record, &slot.key), agent.flatten().map_or("", Agent::as_str), false))
}

/// `conversation.new`: a new conversation in the slot's own place (resume model rule 3, Hayden's Q3: the same tab and
/// slot). In a terminal the new agent starts before the old one ends, so the session never has no terminal, which would
/// stop it, and the app keeps the tab both are labeled for.
fn new_conversation(inner: &Arc<Inner>, input: ConversationNewIn) -> Result<ConversationView, RpcError> {
    let session = resolve(&inner.state(), &input.session)?;
    let command = agent_command(inner, &session)?;
    let slot = slot(inner, &session, input.terminal.as_deref(), command)?;
    let Some(agent) = slot.agent() else {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{} runs no agent ktrlr knows, so ktrlr cannot start its conversation", slot.command)));
    };
    let live = agent_sessions::live_terminals(inner, &session);
    let old_terminal = slot_terminal(&live, &slot.key).cloned();
    if !input.force {
        let state = inner.state();
        let conversation = state.conversations.by_key.get(&slot.key);
        if conversation.is_some_and(|c| in_turn(c.status)) || agent_terminal_working(&state, &session, &slot.key) {
            return Err(RpcError::new(ErrorKind::Conflict, format!("the agent of session {} is working", session.id)).hint("wait for its turn to end, interrupt it, or pass force"));
        }
        if let Some(conversation) = conversation {
            stop_hook_conflict(conversation, &session.id, "a new conversation", "start it after the hook answers, or pass force to end it")?;
        }
    }
    if let Some(conversation) = inner.state().conversations.by_key.remove(&slot.key) {
        stop_process(conversation.process);
    }
    let fresh = (!agent_picks_its_id(inner, slot.identity.as_ref())).then(sessions::new_uuid);
    update_slot(inner, &slot.key, |_, held| *held = fresh)?;
    let terminal = slot.key.terminal.clone();
    if session.state == SessionState::Active {
        if AgentView::of(&slot.session.props) == AgentView::Conversation {
            start_new(inner, &session.id, terminal.as_deref(), None)?;
        } else {
            let record = resolve(&inner.state(), &session.id)?;
            let fresh_slot = Slot { session: as_slot(&record, &slot.key), key: slot.key.clone(), command: slot.command.clone(), identity: slot.identity.clone() };
            to_terminal(inner, fresh_slot, agent, true)?;
            if let Some(old) = old_terminal
                && let Err(e) = inner.terminals.kill(&old.address)
                && e.kind() != ErrorKind::NotFound
            {
                tracing::warn!(terminal = %old.address, "cannot end the old conversation's agent terminal: {}", e.message);
            }
        }
    }
    let record = resolve(&inner.state(), &session.id)?;
    let terminals = agent_sessions::live_terminals(inner, &record);
    let mut state = inner.state();
    state.live.terminals.insert(record.id.clone(), terminals);
    publish(&mut state, &record, "session.updated");
    publish_changed(&mut state, &slot.key);
    Ok(view_of(&state, &slot.key, &as_slot(&record, &slot.key), agent.as_str(), false))
}

/// `conversation.adopt`: the calling agent terminal runs conversation `id` (claude's start, /clear or /resume, reported by
/// the SessionStart hook `agent_wiring::session_hooks` installs), so its place holds that id from now on (resume model,
/// t-c1l39iu1 slice f). The terminal is named by core's id, which `HC_TERMINAL_ID` gives without the machine.
///
/// The caller need not prove itself with `KTRLR_TOKEN`: a terminal opened on a running session (an extra agent, one
/// brought back by Start) gets none, since the daemon keeps only the token's hash. The terminal must still be one of
/// the named session's running agent terminals, and the most a false claim does is move that place to another id.
fn adopt(inner: &Arc<Inner>, caller: Option<&Caller>, input: ConversationAdoptIn) -> Result<ConversationAdoptOut, RpcError> {
    let Some(caller) = caller else {
        return Err(RpcError::new(ErrorKind::Invalid, "conversation.adopt needs the calling session").hint("run it in the session's agent terminal, where KTRLR_SESSION is set"));
    };
    let session = resolve(&inner.state(), &caller.id)?;
    let wanted = input.terminal.as_deref().unwrap_or_default();
    let short = |address: &str| address.rsplit('/').next().unwrap_or(address).to_owned();
    let live = agent_sessions::live_terminals(inner, &session);
    let Some(terminal) = live.iter().find(|t| t.is_live() && t.labels.get(sessions::view::ROLE_LABEL).is_some_and(|r| r == Role::Agent.as_str()) && short(&t.address) == short(wanted)) else {
        return Err(RpcError::new(ErrorKind::NotFound, format!("session {} has no running agent terminal {wanted}", session.id)));
    };
    let name = terminal.labels.get(TERMINAL_LABEL).cloned().unwrap_or_default();
    let key = if terminal.labels.get(AGENT_SLOT_LABEL).is_some_and(|s| s == EXTRA_AGENT_SLOT) { ConvKey::extra(&session.id, &name) } else { ConvKey::main(&session.id) };
    let id = input.id.trim().to_owned();
    // Every claude start reports its conversation, so most calls name the one the place already holds.
    if as_slot(&session, &key).agent_session_id.as_deref() == Some(id.as_str()) && terminal.labels.get(AGENT_SESSION_LABEL) == Some(&id) {
        return Ok(ConversationAdoptOut { session: session.id, terminal: name, agent_session_id: id });
    }
    let held = id.clone();
    update_slot(inner, &key, move |_, slot_id| *slot_id = Some(held))?;
    if let Err(e) = inner.terminals.label(&terminal.address, &Labels::from([(AGENT_SESSION_LABEL.to_owned(), id.clone())])) {
        tracing::warn!(terminal = %terminal.address, "cannot label the agent terminal with its new conversation: {}", e.message);
    }
    tracing::info!(session = %session.id, terminal = %name, "the agent terminal moved to another conversation");
    let record = resolve(&inner.state(), &session.id)?;
    let terminals = agent_sessions::live_terminals(inner, &record);
    let mut state = inner.state();
    state.live.terminals.insert(record.id.clone(), terminals);
    publish(&mut state, &record, "session.updated");
    Ok(ConversationAdoptOut { session: record.id, terminal: name, agent_session_id: id })
}

/// Checks that `agent`, when a call names one, is an agent of the session. The call acts on the session whatever it names.
fn check_agent(inner: &Arc<Inner>, caller: Option<&Caller>, session: &str, agent: Option<&str>) -> Result<(), RpcError> {
    match ktrlr_ops::agent::conversation::named_agent(agent, None)? {
        Some(name) => crate::agent_address::resolve(inner, caller, session, Some(name)).map(drop),
        None => Ok(()),
    }
}

pub fn conversation_handlers(router: &mut Router) {
    use crate::agent_address::conversation_terminal as agent_of;
    router.bind_free::<ConversationShow>(|inner, caller, input| show(inner, &input.session, agent_of(inner, caller, &input.session, &input)?.as_deref()));
    router.bind_free::<ConversationSwitch>(|inner, caller, mut input| {
        input.terminal = agent_of(inner, caller, &input.session, &input)?;
        switch(inner, input)
    });
    router.bind_free::<ktrlr_ops::agent::sessions::SessionSwitch>(|inner, caller, input| {
        let main = crate::agent_address::conversation_terminal_of(inner, caller, &input.session, input.agent.as_deref())?;
        if let Some(other) = main {
            return Err(RpcError::new(ErrorKind::Invalid, format!("agent {other} of session {} is not its main agent, and only the main agent switches", input.session)));
        }
        swap::switch_agent(inner, input)
    });
    router.bind_free::<ConversationSend>(|inner, caller, mut input| {
        input.terminal = agent_of(inner, caller, &input.session, &input)?;
        send(inner, input)
    });
    router.bind_free::<ConversationShell>(|inner, caller, mut input| {
        input.terminal = agent_of(inner, caller, &input.session, &input)?;
        shell::shell(inner, input)
    });
    router.bind_free::<ConversationAnswer>(|inner, caller, mut input| {
        input.terminal = agent_of(inner, caller, &input.session, &input)?;
        answer(inner, input)
    });
    router.bind_free::<ConversationInterrupt>(|inner, caller, input| interrupt(inner, &input.session, agent_of(inner, caller, &input.session, &input)?.as_deref()));
    router.bind_free::<ConversationMode>(|inner, caller, mut input| {
        input.terminal = agent_of(inner, caller, &input.session, &input)?;
        set_mode(inner, input)
    });
    router.bind_free::<ConversationModel>(|inner, caller, mut input| {
        input.terminal = agent_of(inner, caller, &input.session, &input)?;
        set_model(inner, input)
    });
    router.bind_free::<ConversationAttach>(|inner, caller, input| {
        check_agent(inner, caller, &input.session, input.agent.as_deref())?;
        attach(inner, input)
    });
    router.bind_free::<ConversationFiles>(|inner, caller, input| {
        check_agent(inner, caller, &input.session, input.agent.as_deref())?;
        list_files(inner, input)
    });
    router.bind_free::<ktrlr_ops::agent::conversation::ConversationHistory>(|inner, _, input| history::history(inner, input));
    router.bind_free::<ConversationImageShow>(|inner, caller, mut input| {
        input.terminal = agent_of(inner, caller, &input.session, &input)?;
        image(inner, input)
    });
    router.bind_free::<ConversationTaskOutputShow>(|inner, caller, mut input| {
        input.terminal = agent_of(inner, caller, &input.session, &input)?;
        task_output(inner, input)
    });
    router.bind_free::<ConversationTaskStop>(|inner, caller, mut input| {
        input.terminal = agent_of(inner, caller, &input.session, &input)?;
        task_stop(inner, input)
    });
    router.bind_free::<ConversationClose>(|inner, caller, mut input| {
        input.terminal = agent_of(inner, caller, &input.session, &input)?;
        close(inner, input)
    });
    router.bind_free::<ConversationNew>(|inner, caller, mut input| {
        input.terminal = agent_of(inner, caller, &input.session, &input)?;
        new_conversation(inner, input)
    });
    router.bind_free::<ConversationAdopt>(|inner, caller, input| adopt(inner, caller, input));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flag_value_is_one_word_of_the_login_shell_even_when_empty_or_quoted() {
        let model = |value| with_flag_values("claude --model opus", &[("--model", &["--model"], Some(value))]);
        assert_eq!(model(""), "claude --model ''", "an empty value keeps its argument");
        let quoted = if cfg!(windows) { "'it''s'" } else { r"'it'\''s'" };
        assert_eq!(model("it's"), format!("claude --model {quoted}"), "PowerShell doubles a quote; POSIX closes and reopens");
    }

    #[test]
    fn a_codex_terminal_starts_without_the_shared_app_server_daemon() {
        let with_terminal_flags = |line: &str| driver_for(identity_of(line).as_ref()).map_or(line.to_owned(), |driver| terminal_start(driver, line, None));
        assert_eq!(with_terminal_flags("codex"), "codex --no-daemon");
        assert_eq!(with_terminal_flags("FOO='a b' /opt/bin/codex -c k=v resume --last"), "FOO='a b' /opt/bin/codex --no-daemon -c k=v resume --last", "after the program word, before its subcommand");
        assert_eq!(with_terminal_flags("codex --no-daemon --yolo"), "codex --no-daemon --yolo", "a line that has the flag keeps it once");
        assert_eq!(with_terminal_flags("claude --dangerously-skip-permissions"), "claude --dangerously-skip-permissions");
        assert_eq!(with_terminal_flags("pi"), "pi");
        assert_eq!(with_terminal_flags("vim notes.md"), "vim notes.md", "not an agent ktrlr knows");
    }

    #[test]
    fn a_view_carries_mode_info_for_each_of_its_modes() {
        let root = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(root.path());
        let mut state = daemon.inner.state();
        let key = ConvKey::main("s-1");
        entry(&mut state, &key, Agent::Claude);
        let session = Session {
            id: "s-1".into(),
            machine: sessions::LOCAL_MACHINE.into(),
            name: "n".into(),
            slug: "n".into(),
            remote: String::new(),
            repo: String::new(),
            path: String::new(),
            owned: false,
            state: SessionState::Active,
            launch: sessions::Launch::default(),
            props: Default::default(),
            tags: Vec::new(),
            created_at: ktrlr_kernel::Timestamp(1),
            updated_at: ktrlr_kernel::Timestamp(1),
            kind: Kind::Code,
            workspace: None,
            agent_session_id: None,
            source_item: None,
            token_hash: None,
        };
        let view = view_of(&state, &key, &session, "claude", false);
        assert!(!view.modes.is_empty());
        assert_eq!(view.mode_info.iter().map(|m| &m.value).collect::<Vec<_>>(), view.modes.iter().collect::<Vec<_>>());
    }
    use ktrlr_ops::agent::conversation::ToolCall;

    fn item(kind: ItemKind, streaming: bool, tool: Option<ToolCall>) -> Item {
        Item { id: "i".into(), kind, text: String::new(), tool, streaming, started_at: None, ended_at: None, event: None, images: Vec::new(), parent: None }
    }

    #[test]
    fn an_agent_terminal_offers_the_conversation_view_by_its_program() {
        assert_eq!(terminal_program("Claude-2"), "claude", "an extra agent's number and the name's case do not matter");
        assert_eq!(terminal_program("claude-x"), "claude-x", "only a number marks an extra agent");
        assert_eq!(no_view("claude"), None);
        assert_eq!(no_view("opencode"), None);
        assert!(no_view("aider").is_some_and(|why| why.starts_with("aider has no conversation view.")));
    }

    fn tool(name: &str, input: Value, status: ToolStatus) -> Option<ToolCall> {
        Some(ToolCall { name: name.into(), input, status, ..ToolCall::default() })
    }

    #[test]
    fn carried_transcripts_are_found_under_the_new_folder_and_never_overwritten() {
        let root = tempfile::tempdir().unwrap();
        // The real path, as claude names its folders after it: /var is a link to /private/var on macOS.
        let root = dunce::canonicalize(root.path()).unwrap();
        let (claude_dir, pi_dir) = (root.join("claude"), root.join("pi/sessions"));
        let (from, to) = (root.join("old"), root.join("new"));
        let (from_text, to_text) = (from.to_string_lossy().into_owned(), to.to_string_lossy().into_owned());
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        let (claude_store, pi_store) = (claude::Store(claude_dir.clone()), pi::Store(pi_dir.clone()));
        let claude_file = claude_store.folder(&from).unwrap().join("c-1.jsonl");
        let pi_file = pi_store.folder(&from).unwrap().join("2026-12-01T00-00-00Z_p-1.jsonl");
        for file in [&claude_file, &pi_file] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "{}\n").unwrap();
        }
        let held = [(Agent::Claude, "c-1".to_owned()), (Agent::Claude, "missing".to_owned()), (Agent::Pi, "p-1".to_owned()), (Agent::Codex, "x-1".to_owned())];
        let stores = |agent: Agent| -> Option<Box<dyn TranscriptStore>> {
            match agent {
                Agent::Claude => Some(Box::new(claude::Store(claude_dir.clone()))),
                Agent::Pi => Some(Box::new(pi::Store(pi_dir.clone()))),
                Agent::Codex | Agent::Acp(_) => None,
            }
        };
        carry_files(&held, stores, &from, &to).unwrap();
        assert!(claude_store.file(&to_text, "c-1").is_some_and(|f| f.starts_with(claude_store.folder(&to).unwrap())));
        assert!(pi_store.file(&to_text, "p-1").is_some_and(|f| f.starts_with(pi_store.folder(&to).unwrap())));
        assert!(!claude_file.exists() && !pi_file.exists());
        assert!(claude_store.file(&from_text, "missing").is_none());

        let (waiting, taken) = (claude_store.folder(&from).unwrap().join("c-2.jsonl"), claude_store.folder(&to).unwrap().join("c-2.jsonl"));
        std::fs::write(&waiting, "mine").unwrap();
        std::fs::write(&taken, "theirs").unwrap();
        let clash = carry_files(&[(Agent::Claude, "c-2".to_owned())], |agent| (agent == Agent::Claude).then(|| Box::new(claude::Store(claude_dir.clone())) as Box<dyn TranscriptStore>), &from, &to)
            .unwrap_err();
        assert!(clash.message.contains("c-2.jsonl"), "{clash:?}");
        assert_eq!((std::fs::read_to_string(&waiting).unwrap(), std::fs::read_to_string(&taken).unwrap()), ("mine".to_owned(), "theirs".to_owned()));
    }

    #[test]
    fn claude_and_pi_never_guess_a_conversation_from_the_folder() {
        let root = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(root.path()).unwrap();
        let daemon = crate::Daemon::open_for_test(&root);
        let inner = &daemon.inner;
        let work = root.join("work");
        std::fs::create_dir_all(&work).unwrap();
        for (agent, command, older, newer) in [(Agent::Claude, "claude", "c-old.jsonl", "c-extra.jsonl"), (Agent::Pi, "pi", "2026-12-01T00-00-00Z_c-old.jsonl", "2026-12-01T00-00-10Z_c-extra.jsonl")] {
            let folder = agent.adapter().store(inner).unwrap().folder(&work).unwrap();
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join(older), "{}\n").unwrap();
            std::fs::File::options().write(true).open(folder.join(older)).unwrap().set_modified(std::time::SystemTime::now() - Duration::from_secs(30)).unwrap();
            std::fs::write(folder.join(newer), "{}\n").unwrap();
            let mut session = Session {
                id: format!("s-{command}"),
                machine: sessions::LOCAL_MACHINE.into(),
                name: "n".into(),
                slug: "n".into(),
                remote: String::new(),
                repo: String::new(),
                path: work.to_string_lossy().into_owned(),
                owned: false,
                state: SessionState::Active,
                launch: sessions::Launch::default(),
                props: Default::default(),
                tags: Vec::new(),
                created_at: ktrlr_kernel::Timestamp(1),
                updated_at: ktrlr_kernel::Timestamp(1),
                kind: Kind::Code,
                workspace: None,
                agent_session_id: None,
                source_item: None,
                token_hash: None,
            };
            session.props.insert(CONVERSATIONS_PROP.into(), json!({"extra": {"agent_session_id": "c-extra"}}));
            inner.state().sessions.save(&session).unwrap();
            let slot = Slot { key: ConvKey::main(&session.id), session, command: command.to_owned(), identity: identity_of(command) };
            assert_eq!(guess_id(inner, &slot, agent, None), None, "{command}");
        }
    }

    /// #16: an extra claude tab resumed a conversation of another checkout, which claude cannot open there, and exited.
    #[test]
    fn claude_and_pi_resume_only_a_conversation_filed_under_the_sessions_folder() {
        let root = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(root.path()).unwrap();
        let daemon = crate::Daemon::open_for_test(&root);
        let inner = &daemon.inner;
        let (work, earlier) = (root.join("repo-cow-aaaaaa"), root.join("repo-cow-bbbbbb"));
        for (agent, command, file) in [(Agent::Claude, "claude", "c-1.jsonl"), (Agent::Pi, "pi", "2026-12-01T00-00-00Z_c-1.jsonl")] {
            let store = agent.adapter().store(inner).unwrap();
            for folder in [&work, &earlier] {
                std::fs::create_dir_all(folder).unwrap();
                std::fs::create_dir_all(store.folder(folder).unwrap()).unwrap();
            }
            std::fs::write(store.folder(&earlier).unwrap().join(file), "{}\n").unwrap();
            let session = sessions::new_session("s-1".into(), "n".into(), work.to_string_lossy().into_owned(), String::new(), false, Default::default(), ktrlr_kernel::Timestamp(1));
            assert!(store.file(&session.path, "c-1").is_some(), "{command}: history still finds it by id");
            assert_eq!(resume_line(inner, &session, identity_of(command).as_ref(), command, "c-1"), None, "{command}: another checkout's conversation");

            std::fs::write(store.folder(&work).unwrap().join(file), "{}\n").unwrap();
            assert!(resume_line(inner, &session, identity_of(command).as_ref(), command, "c-1").is_some(), "{command}: its own folder's conversation resumes");
        }
        daemon.stop();
    }

    #[test]
    fn carry_transcripts_reads_each_sessions_agent_and_conversation_id() {
        let root = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(root.path());
        let inner = &daemon.inner;
        let claude_store = Agent::Claude.adapter().store(inner).unwrap();
        let (from, to) = (root.path().join("old"), root.path().join("new"));
        let file = claude_store.folder(&from).unwrap().join("c-9.jsonl");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "{}\n").unwrap();
        let session = |id: Option<&str>| Session {
            id: "s-1".into(),
            machine: sessions::LOCAL_MACHINE.into(),
            name: "n".into(),
            slug: "n".into(),
            remote: String::new(),
            repo: String::new(),
            path: from.to_string_lossy().into_owned(),
            owned: false,
            state: SessionState::Active,
            launch: sessions::Launch { agent: Some("claude".into()), ..Default::default() },
            props: Default::default(),
            tags: Vec::new(),
            created_at: ktrlr_kernel::Timestamp(1),
            updated_at: ktrlr_kernel::Timestamp(1),
            kind: Kind::Code,
            workspace: None,
            agent_session_id: id.map(str::to_owned),
            source_item: None,
            token_hash: None,
        };
        carry_transcripts(inner, &[session(None), session(Some("c-9"))], &from, &to).unwrap();
        assert!(claude_store.folder(&to).unwrap().join("c-9.jsonl").is_file() && !file.exists());
    }

    #[test]
    fn an_extra_agent_sees_its_own_entry_in_place_of_the_main_agents_fields() {
        let mut session = Session {
            id: "s-1".into(),
            machine: sessions::LOCAL_MACHINE.into(),
            name: "n".into(),
            slug: "n".into(),
            remote: String::new(),
            repo: String::new(),
            path: "/w".into(),
            owned: false,
            state: SessionState::Active,
            launch: sessions::Launch::default(),
            props: Default::default(),
            tags: Vec::new(),
            created_at: ktrlr_kernel::Timestamp(1),
            updated_at: ktrlr_kernel::Timestamp(1),
            kind: Kind::Code,
            workspace: None,
            agent_session_id: Some("main-id".into()),
            source_item: None,
            token_hash: None,
        };
        session.props.insert(VIEW_PROP.into(), json!("conversation"));
        session.props.insert(MODEL_PROP.into(), json!("opus"));
        session.props.insert(CONVERSATIONS_PROP.into(), json!({"pi-2": {"view": "conversation", "agent_session_id": "pi-2-id", "mode": "plan"}, "pi-3": {"agent_session_id": "pi-3-id"}}));
        let main = ConvKey::main("s-1");
        assert_eq!(as_slot(&session, &main).agent_session_id.as_deref(), Some("main-id"));
        let extra = as_slot(&session, &ConvKey::extra("s-1", "pi-2"));
        assert_eq!((extra.agent_session_id.as_deref(), AgentView::of(&extra.props), mode_of(&extra), extra.props.get(MODEL_PROP)), (Some("pi-2-id"), AgentView::Conversation, Some("plan"), None));
        let fresh = as_slot(&session, &ConvKey::extra("s-1", "pi-4"));
        assert_eq!((fresh.agent_session_id, AgentView::of(&fresh.props)), (None, AgentView::Terminal), "an extra with no entry yet has nothing of the main agent's");
        assert_eq!(held_ids(&session, &ConvKey::extra("s-1", "pi-2")), ["main-id", "pi-3-id"]);
        assert_eq!(held_ids(&session, &main), ["pi-2-id", "pi-3-id"]);
    }

    #[test]
    fn the_agent_rows_read_the_props_the_daemon_writes() {
        use sessions::agents;
        assert_eq!(
            [VIEW_PROP, MODE_PROP, MODEL_PROP, EFFORT_PROP, CONVERSATIONS_PROP, COMMAND_PROP, DRIVER_PROP, ADAPTER_PROP, VARIANT_PROP, WRAPPER_PROP, PROMOTED_PROP],
            [
                agents::VIEW_PROP,
                agents::MODE_PROP,
                agents::MODEL_PROP,
                agents::EFFORT_PROP,
                agents::CONVERSATIONS_PROP,
                agents::COMMAND_PROP,
                agents::DRIVER_PROP,
                agents::ADAPTER_PROP,
                agents::VARIANT_PROP,
                agents::WRAPPER_PROP,
                agents::PROMOTED_PROP
            ]
        );
        let mut entry: Map<String, Value> = SLOT_FIELDS.iter().map(|(field, _)| ((*field).to_owned(), json!(field))).collect();
        entry.insert("view".into(), json!("conversation"));
        entry.insert(SLOT_ID_FIELD.into(), json!("id-1"));
        let mut session = sessions::new_session("s-1".into(), "n".into(), "/w".into(), String::new(), false, Map::new(), ktrlr_kernel::Timestamp(1));
        session.props.insert(CONVERSATIONS_PROP.into(), json!({"extra": entry}));
        let rows = agents::derive(&session);
        let row = rows.iter().find(|r| r.name == "extra").expect("the entry is a row");
        assert_eq!(
            (row.view.as_str(), row.mode.as_deref(), row.model.as_deref(), row.effort.as_deref(), row.command.as_str(), row.conversation.as_deref()),
            ("conversation", Some("mode"), Some("model"), Some("effort"), "command", Some("id-1"))
        );
        assert_eq!(row.identity, Some(Identity { driver: "driver".into(), adapter: Some("adapter".into()), variant: Some("variant".into()), wrapper: Some("wrapper".into()) }));
    }

    #[test]
    fn flags_come_out_and_the_rest_of_the_line_stays_as_written() {
        assert_eq!(without_flags("claude  --a 1 --settings '{\"x\":  2}' --b", &["--a"], &["--b"]), "claude --settings '{\"x\":  2}'");
        assert_eq!(without_flags("codex -s=read-only -c k=v", &["-s"], &[]), "codex -c k=v");
        assert_eq!(without_flags("codex --sandbox", &["--sandbox"], &[]), "codex");
        assert_eq!(without_flags("claude", &["--a"], &["--b"]), "claude");
    }

    #[test]
    fn the_live_line_names_what_the_agent_does_in_the_running_turn() {
        let working = |items: &[Item]| activity(ConversationStatus::Working, Some(Agent::Claude), items);
        assert_eq!(activity(ConversationStatus::Idle, Some(Agent::Claude), &[]), None);
        assert_eq!(activity(ConversationStatus::Starting, Some(Agent::Pi), &[]).as_deref(), Some("Starting pi"));
        assert_eq!(activity(ConversationStatus::Blocked, Some(Agent::Claude), &[]).as_deref(), Some("Waiting for your answer"));
        assert_eq!(working(&[item(ItemKind::User, false, None)]).as_deref(), Some("Working"));
        assert_eq!(working(&[item(ItemKind::Thinking, true, None)]).as_deref(), Some("Thinking"));
        assert_eq!(working(&[item(ItemKind::Tool, false, tool("Bash", json!({"command": "cargo test\n--all"}), ToolStatus::Running))]).as_deref(), Some("Running cargo test"));
        assert_eq!(working(&[item(ItemKind::Tool, true, tool("Write", json!({"file_path": "/w/src/lib.rs"}), ToolStatus::Running))]).as_deref(), Some("Writing lib.rs"));
        assert_eq!(working(&[item(ItemKind::Tool, true, tool("Edit", json!({}), ToolStatus::Running))]).as_deref(), Some("Editing Edit"));
        assert_eq!(working(&[item(ItemKind::Tool, false, tool("mcp__x__y", json!({}), ToolStatus::Running))]).as_deref(), Some("Running mcp__x__y"));
        let finished = item(ItemKind::Tool, false, tool("Bash", json!({"command": "ls"}), ToolStatus::Done));
        assert_eq!(working(&[finished.clone()]).as_deref(), Some("Working"), "a finished tool is no longer what happens");
        let earlier_turn = [item(ItemKind::Thinking, true, None), item(ItemKind::User, false, None)];
        assert_eq!(working(&earlier_turn).as_deref(), Some("Working"), "only the running turn counts");
    }

    #[test]
    fn an_item_starts_once_and_ends_when_it_settles() {
        let mut thought = item(ItemKind::Thinking, true, None);
        stamp(&mut thought, 10);
        assert_eq!((thought.started_at, thought.ended_at), (Some(10), None));
        thought.streaming = false;
        stamp(&mut thought, 25);
        stamp(&mut thought, 40);
        assert_eq!((thought.started_at, thought.ended_at), (Some(10), Some(25)));
        let mut asking = item(ItemKind::Tool, false, tool("Bash", json!({}), ToolStatus::Asking));
        stamp(&mut asking, 5);
        assert_eq!(asking.ended_at, None, "a tool that waits for an answer has not ended");
    }

    fn cut_off_conversation() -> Conversation {
        let mut conversation = Conversation::default();
        let rows = [
            ("u", item(ItemKind::User, false, None)),
            ("done", item(ItemKind::Tool, false, tool("Bash", json!({"command": "ls"}), ToolStatus::Done))),
            ("thought", item(ItemKind::Thinking, true, None)),
            ("running", item(ItemKind::Tool, false, tool("Bash", json!({"command": "cargo test"}), ToolStatus::Running))),
            ("asking", item(ItemKind::Tool, false, Some(ToolCall { request: Some("r1".into()), ..tool("Write", json!({"file_path": "a.txt"}), ToolStatus::Asking).unwrap() }))),
            ("empty", item(ItemKind::Tool, true, tool("Bash", Value::Null, ToolStatus::Running))),
        ];
        for (id, row) in rows {
            conversation.transcript.entry(id, || Item { id: id.into(), ..row });
        }
        conversation
    }

    #[test]
    fn a_turn_cut_off_by_its_process_ending_settles_its_open_rows_and_says_so() {
        let mut conversation = cut_off_conversation();
        assert!(conversation.end_cut_off_turn(ConversationStatus::Working, 50));
        let items = &conversation.transcript.items;
        let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["u", "done", "thought", "running", "asking", "cut-off-50"], "the row with no input goes, a mark ends the turn");
        assert!(items.iter().all(|i| !i.streaming), "nothing streams after the process ended");
        let status = |id: &str| conversation.transcript.get(id).and_then(|i| i.tool.as_ref()).map(|t| (t.status, t.request.clone()));
        assert_eq!(status("done"), Some((ToolStatus::Done, None)), "a finished call stays finished");
        assert_eq!(status("running"), Some((ToolStatus::Lost, None)));
        assert_eq!(status("asking"), Some((ToolStatus::Lost, None)), "no approval outlives the process that asked");
        assert_eq!(conversation.transcript.get("running").and_then(|i| i.ended_at), Some(50));
        let mark = conversation.transcript.get("cut-off-50").unwrap();
        assert_eq!((mark.kind, mark.event.as_ref().map(|e| (e.kind, e.summary.as_str()))), (ItemKind::Event, Some((EventKind::Interrupted, CUT_OFF))));
        assert!(activity(ConversationStatus::Stopped, Some(Agent::Claude), items).is_none(), "no live line is left");
    }

    #[test]
    fn a_process_that_ends_between_turns_adds_no_mark_and_a_settled_feed_is_left_alone() {
        let mut conversation = cut_off_conversation();
        assert!(conversation.end_cut_off_turn(ConversationStatus::Idle, 50));
        assert!(conversation.transcript.items.iter().all(|i| i.kind != ItemKind::Event), "an idle agent was in no turn");
        assert!(!conversation.end_cut_off_turn(ConversationStatus::Idle, 60), "a second end finds nothing open");
    }
}
