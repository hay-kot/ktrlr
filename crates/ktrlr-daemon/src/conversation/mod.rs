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
pub(crate) mod answer;
pub(crate) mod attachments;
pub(crate) mod braking;
pub(crate) mod claude;
pub(crate) mod codex;
pub(crate) mod codex_host;
pub(crate) mod cut_switch;
pub(crate) mod files;
pub(crate) mod group;
pub(crate) mod handoff;
pub(crate) mod history;
pub(crate) mod host;
pub(crate) mod images;
mod input;
mod late_answer;
mod leaving;
pub(crate) mod mode_switch;
pub(crate) mod on_record;
pub(crate) mod pi;
pub(crate) mod queue;
pub(crate) mod read;
pub(crate) mod rollout;
pub(crate) mod shell;
pub(crate) mod skills;
pub(crate) mod starts;
pub(crate) mod store;
pub(crate) mod swap;
pub(crate) mod task_output;
mod turn_changes;
mod unsent;
pub(crate) mod write;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use store::{HistoryMeta, TranscriptStore};

use core_client::types::{Labels, Terminal};
use ktrlr_ops::agent::conversation::{
    AgentView, CommandChoice, ContextUse, ConversationAdopt, ConversationAdoptIn, ConversationAdoptOut, ConversationAnswer, ConversationAnswerIn, ConversationAttach, ConversationAttachIn,
    ConversationAttached, ConversationClose, ConversationCloseIn, ConversationDismiss, ConversationDismissIn, ConversationFiles, ConversationFilesIn, ConversationFilesOut, ConversationImage,
    ConversationImageIn, ConversationImageShow, ConversationInterrupt, ConversationMode, ConversationModeIn, ConversationModel, ConversationModelIn, ConversationNew, ConversationNewIn,
    ConversationQueue, ConversationQueueMove, ConversationQueueRemove, ConversationQueueSend, ConversationSend, ConversationSendIn, ConversationShell, ConversationShow, ConversationStatus,
    ConversationSubagent, ConversationSubagentShow, ConversationSubagentShowIn, ConversationSubagentStop, ConversationSubagentStopIn, ConversationSwitch, ConversationTaskIn, ConversationTaskOutput,
    ConversationTaskOutputShow, ConversationTaskStop, ConversationView, ConversationViewIn, EventKind, ExtensionText, HarnessEvent, Item, ItemKind, ModeInfo, ModelChoice, NotSent, Subagent,
    SubagentStatus, ToolStatus,
};
use ktrlr_ops::core::terminals::{SendText, SentOut};
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use serde_json::{Map, Value, json};
use sessions::view::{AGENT_ADAPTER_LABEL, AGENT_COMMAND_LABEL, AGENT_DRIVER_LABEL, AGENT_SESSION_LABEL, AGENT_VARIANT_LABEL, AGENT_WRAPPER_LABEL, ENDING_VIEW_LABEL, Role, TERMINAL_LABEL};
use sessions::{AgentRecord, AgentState, Identity, Kind, Session, State as SessionState};

use self::adapter::{AgentAdapter, Fold};
use self::attachments::Attachments;
use self::input::{AgentInput, Limits, Pipe, Ticket, Undelivered};
use crate::agent_launches::Launched;
use crate::agent_sessions::{self, agent_name, publish, resolve, run_spec};
use crate::text::clip_words;
use crate::{Caller, Inner, Router, State, lock};
use crate::{agent_address, agent_rows};
pub(crate) use late_answer::{has_late_answer, has_readable_box, is_in_turn, late_answer_came, send_late_answer, takes_late_answer};
use leaving::Leaving;
pub(crate) use starts::{Planned, Since, Starting};
// The lines built here run in the login shell, as a profile's line does (`agent_sessions::command_argv`): PowerShell on
// Windows, so they quote the same way. Model ids carry brackets (`claude-opus-4-8[1m]`), which a shell reads as a glob.
use crate::rules::shell_word;
use ::workspaces::driver::{self, Driver, IdSource, InTerminal, Launch, cut_words, shell_word_ranges};

/// How often a growing text item goes out while it streams. A turn streams hundreds of deltas; clients only need to keep up with reading.
const STREAM_PUBLISH: Duration = Duration::from_millis(50);
/// How long after a whole list the next one goes out for calls that went in before other items. A script can make hundreds of calls, and
/// the list has the whole conversation.
const PLACED_PUBLISH: Duration = Duration::from_millis(500);
/// The same while guests follow: a guest takes one list a second (`GuestTiming::snapshots_per_sec`) and slows a host that sends more.
const PLACED_PUBLISH_SHARED: Duration = Duration::from_secs(2);
/// What those lists may take of a client's link, which can be a phone's: a long conversation has megabytes.
const PLACED_BYTES_PER_SEC: usize = 1 << 20;

fn list_pause(bytes: usize, is_shared: bool) -> Duration {
    let least = if is_shared { PLACED_PUBLISH_SHARED } else { PLACED_PUBLISH };
    least.max(Duration::from_secs_f64(bytes as f64 / PLACED_BYTES_PER_SEC as f64))
}

/// How long the thread that closes expired questions sleeps at most before it looks again.
const EXPIRY_STEP_MS: u64 = 1000;
/// How long the thread that follows background subagents sleeps at most before it looks again.
const BACKGROUND_STEP: Duration = Duration::from_secs(1);
/// How much of the process's stderr a failure keeps for its notice.
const STDERR_TAIL: usize = 2048;

/// A conversation's items in order, with an index by id.
#[derive(Default, Clone)]
pub(crate) struct Transcript {
    pub(crate) items: Vec<Item>,
    index: HashMap<String, usize>,
    pub(crate) images: images::Images,
    /// When the agent's own record says it got a message (ms since the epoch), by item id. `Item::started_at` is a time the daemon saw.
    pub(crate) recorded_at: HashMap<String, u64>,
    /// The subagents that go on after their call.
    runs: pi::background::Runs,
    shell_stops: pi::shells::StopCommands,
    shell_ends: pi::shells::EarlyEnds,
    /// `restart` emptied it or an item moved since the runtime last looked: clients must take the whole list for the items they hold.
    restarted: bool,
    /// The calls that other calls made since the runtime last looked, and whether each went in before other items.
    nested: Vec<(String, bool)>,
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

    /// Takes out the items `waits` picks. The flag says whether they were the last ones.
    fn take_waiting(&mut self, waits: impl Fn(&Item) -> bool) -> (Vec<Item>, bool) {
        let waiting: Vec<Item> = self.items.iter().filter(|item| waits(item)).cloned().collect();
        let were_last = self.items.iter().rev().take_while(|item| waits(item)).count() == waiting.len();
        if were_last {
            // For each record of a long history, so without a look at the whole index.
            self.items.truncate(self.items.len() - waiting.len());
            for item in &waiting {
                self.index.remove(&item.id);
            }
        } else {
            self.retain(|item| !waits(item));
        }
        (waiting, were_last)
    }

    /// Puts items that `take_waiting` took out back, last.
    fn put_last(&mut self, waiting: Vec<Item>) {
        self.keep_images(&waiting);
        for item in waiting {
            let id = item.id.clone();
            self.entry(&id, || item);
        }
    }

    /// Has `conversation.image` find the images of `items`, which a `restart` or a new read of the transcript forgot.
    fn keep_images(&mut self, items: &[Item]) {
        for image in items.iter().flat_map(|item| &item.images) {
            if let Some(path) = &image.path {
                self.images.keep_file(&image.id, path);
            }
        }
    }

    /// Moves the item at `from` behind the item `after`, or to the start when that is None. It stays when `after` is gone.
    fn move_after(&mut self, from: usize, after: Option<&str>) {
        let to = after.map_or(Some(0), |after| self.index.get(after).map(|at| at + 1));
        if let Some(to) = to.filter(|to| *to < from) {
            self.shift(from, to);
            self.restarted = true;
        }
    }

    /// Moves the last item, a `!command`, before the ones that began after it. Its note is from its end, so what the person sent while it ran
    /// comes first in a replay.
    fn put_before_later(&mut self, id: &str) {
        let last = self.items.len() - 1;
        if self.index.get(id) != Some(&last) {
            return;
        }
        let began = self.items[last].started_at;
        let later = self.items[..last].iter().rev().take_while(|item| began.is_some() && item.started_at > began).count();
        self.shift(last, last - later);
    }

    fn shift(&mut self, from: usize, to: usize) {
        self.items[to..=from].rotate_right(1);
        for at in to..=from {
            self.index.insert(self.items[at].id.clone(), at);
        }
    }

    /// Adds `item`, a call that call `caller` made, after the rows of its caller: the person can send a message, or another call can start,
    /// before a tool makes its next call. It goes last when `caller` is not here.
    pub(crate) fn nest(&mut self, mut item: Item, caller: &str) {
        let id = item.id.clone();
        item.tool.get_or_insert_default().nested_in = Some(caller.to_owned());
        self.entry(&id, || item);
        let last = self.items.len() - 1;
        let Some(&above) = self.index.get(caller).filter(|above| **above < last) else { return self.nested.push((id, false)) };
        let mut callers = HashSet::from([caller]);
        let inside = self.items[above + 1..last].iter().take_while(|item| {
            let is_inside = item.tool.as_ref().and_then(|tool| tool.nested_in.as_deref()).is_some_and(|caller| callers.contains(caller));
            is_inside && callers.insert(&item.id)
        });
        let to = above + 1 + inside.count();
        if to < last {
            self.shift(last, to);
        }
        self.nested.push((id, to < last));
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
    /// The agent refused to open a conversation. Its process can take no message, so it ends, and the next message starts another.
    NotOpened {
        error: String,
    },
}

/// The person's messages that still waited in the agent when it was stopped, by their item ids. It will not run them.
#[derive(Debug, PartialEq)]
pub(crate) struct Dropped {
    pub(crate) messages: Vec<String>,
    /// Whether a turn runs, whose end is still to come.
    pub(crate) in_turn: bool,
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
    /// codex's approval and sandbox as its reply to the thread request reported them.
    pub(crate) approval: Option<codex_host::Approval>,
    /// The settings of a conversation that is open again after the terminal, for a row that gave up its own.
    pub(crate) after_terminal: on_record::Values,
    /// A mode, model or effort change the agent refused, with what it said.
    pub(crate) refused: Option<(Refused, String)>,
    /// The model or effort it refused, when the fold knows which.
    pub(crate) refused_pick: Option<RefusedPick>,
    /// The tokens in the context as of the agent's last model call, and its model's context window.
    pub(crate) context_used: Option<u64>,
    pub(crate) context_window: Option<u64>,
    /// What the agent's extensions changed of what they show, in order.
    pub(crate) extension_ui: Vec<ExtensionUi>,
    /// The agent emptied its context (`/clear`), so the tokens it last reported no longer hold.
    pub(crate) context_cleared: bool,
    /// The agent left its conversation for a new one (`/clear`), whose id it has yet to say. A compaction empties the context and stays.
    pub(crate) conversation_left: Option<Left>,
    /// The person's message whose command made the agent leave, by its item id, when the agent says which (`Fold::name_message`).
    pub(crate) left_on: Option<String>,
    /// The person's messages that the turn which ended took in, by their item ids, from an agent that says which.
    pub(crate) answered: Vec<String>,
    /// The conversation the agent now runs, when it moved to another one (claude's first turn after `/clear`).
    pub(crate) conversation: Option<String>,
    /// The texts of the messages that still waited in the agent when it was stopped, in the order it held them.
    pub(crate) handed_back: Vec<String>,
    /// The messages that a stop made the agent drop, from an agent that says which.
    pub(crate) dropped: Option<Dropped>,
    /// The texts of the messages the agent took, so it cannot hand them back any more.
    pub(crate) taken: Vec<String>,
    /// The texts of the messages the agent refused, with its reason. They would only be refused again, so they show as not sent.
    pub(crate) not_taken: Vec<(String, String)>,
    /// The turn that ended was one Ktrlr stopped, or the one that begins is one the agent still owes a stop.
    pub(crate) stopped: bool,
    /// The items the record changed are the conversation's history, which the agent's process answered (codex, ACP).
    pub(crate) history: bool,
}

/// One change of what an agent's extensions show beside the conversation, by the extension's own key. No text takes it away.
#[derive(Debug, PartialEq)]
pub(crate) enum ExtensionUi {
    Status { key: String, text: Option<String> },
    Widget { key: String, text: Option<String> },
}

/// What the item id of a person's message starts with, in front of a uuid.
const MESSAGE_ID: &str = "local-";

/// Why an agent left its conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Left {
    /// The person's command (`AgentAdapter::leaves_conversation`).
    ByCommand,
    /// Its own doing, as a plan approved with a cleared context. A command the person sent can still wait.
    ByItself,
}

/// A model or effort the agent refused, and the pick it has instead; none when it has its own default.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RefusedPick {
    pub(crate) value: String,
    pub(crate) works: Option<String>,
}

/// What an agent refused to change while it runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    Mode,
    Model,
    Effort,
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
        Self::named(identity.adapter_name())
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

/// What an agent's row asks of it at launch.
#[derive(Default)]
pub(crate) struct Settings<'a> {
    mode: Option<&'a str>,
    model: Option<&'a str>,
    effort: Option<&'a str>,
}

fn settings_of(agent: &AgentRecord) -> Settings<'_> {
    Settings { mode: agent.mode.as_deref(), model: agent.model.as_deref(), effort: agent.effort.as_deref() }
}

/// The settings a launch of `key` takes: the row's, with the skip mode while a share of it is at Skip (`share::skip::launch_mode`).
fn launch_settings<'a>(inner: &Inner, key: &ConvKey, agent: &'a AgentRecord) -> Settings<'a> {
    let mut settings = settings_of(agent);
    if let Some(mode) = crate::share::skip::launch_mode(&inner.state(), key) {
        settings.mode = Some(mode);
    }
    settings
}

/// The mode of `program` that never asks, which a share's Skip all permissions switches it to.
pub(crate) fn skip_mode_of(program: &str) -> Option<&'static str> {
    Agent::named(program).and_then(|agent| agent.adapter().skip_mode())
}

/// The mode the running agent of `key` last confirmed.
pub(crate) fn reported_mode(state: &State, key: &ConvKey) -> Option<String> {
    state.conversations.by_key.get(key).and_then(|c| c.reported_mode.clone())
}

/// The agent's stored mode changed outside `conversation.mode` (a share's restore): its views read it again.
pub(crate) fn mode_stored(state: &mut State, key: &ConvKey) {
    publish_changed(state, key);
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
type Input = Arc<AgentInput>;

/// How long the daemon waits for an agent that does not react. Tests shorten it.
#[derive(Clone, Copy, Debug)]
pub struct AgentPatience {
    /// How long an agent may read nothing of its input before a message counts as not sent. Well under a client's
    /// minute of patience, so the client gets the answer. It counts from when the agent first read, or last took something.
    pub reads: Duration,
    /// How long an agent may take to read for the first time. Long, because a cold start on a loaded machine is slow and
    /// ending it there would only start it again.
    pub starts: Duration,
    /// How long a message that fits in the agent's pipe may wait there unread, from an agent that has read before and says nothing.
    /// As long as a start: a loaded machine, or an extension that blocks the agent, looks the same as an agent that hangs. Stop is
    /// there for a person who does not want to wait, and a healthy agent that is ended loses sight of its background work, which can run on.
    pub unread: Duration,
    /// How long an agent that is about to end may still take to read a message that waits in its pipe. One that reads it ends as
    /// usual, with time to clean up. One that does not is killed, or it could read a message that shows as not sent.
    pub last_read: Duration,
    /// How long a stop waits for the agent to take the interrupt, before its process ends instead.
    pub takes_stop: Duration,
    /// How long the agent gets to end its turn after a stop, before its process ends instead.
    pub stops: Duration,
    /// How long ktrlr waits for an agent terminal it just started to take its first message.
    pub terminal_ready: Duration,
    /// How long a read of past conversations waits in all for the agent process it starts: the start and every answer.
    pub history: Duration,
}

impl Default for AgentPatience {
    fn default() -> Self {
        AgentPatience {
            reads: Duration::from_secs(15),
            starts: Duration::from_secs(180),
            unread: Duration::from_secs(180),
            last_read: Duration::from_secs(1),
            takes_stop: Duration::from_secs(3),
            stops: Duration::from_secs(10),
            terminal_ready: Duration::from_secs(30),
            history: Duration::from_secs(15),
        }
    }
}

impl AgentPatience {
    fn input(&self) -> Limits {
        Limits { reads: self.reads, starts: self.starts, unread: self.unread }
    }
}

/// What the person sent: what it takes to send it again.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
struct Draft {
    text: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    attachments: Vec<String>,
}

/// A message on its way to the agent, from its send until the agent says anything after it has read the message whole. When
/// the process ends before that, the message goes back to the person as not sent.
struct Pending {
    /// Its item.
    id: String,
    /// It started the turn, so without it there is no turn.
    began: bool,
    draft: Draft,
    /// The `!command` runs that went with it.
    runs: Vec<shell::Run>,
    way: Way,
}

/// A message the agent has not shown it took. The agent may still hold it when the person stops the turn, and then hands back
/// only its text (`ModelNews::handed_back`).
struct Unread {
    /// Its item.
    id: String,
    draft: Draft,
    runs: Vec<shell::Run>,
    verbatim: bool,
    /// The text as the agent got it: the draft's, with its files and the `!command` runs.
    text: String,
}

impl Unread {
    fn reads_as(&self, text: &str) -> bool {
        self.text == text || skills::pi_message(text).is_some_and(|(typed, _)| typed == self.text)
    }

    /// The agent may write it out as a template, so its text comes back as another one.
    fn is_command(&self) -> bool {
        self.text.starts_with('/')
    }
}

/// A message the agent handed back when it was stopped.
struct HandedBack {
    message: Unread,
    /// Why it shows as not sent instead of going to the queue.
    not_queued: Option<String>,
}

enum Way {
    /// The fold holds it until the agent is ready for messages (codex, ACP), or until a replay ends.
    Held,
    Sent(Ticket),
    /// An earlier daemon sent it, and the replay has not shown yet that it went whole.
    Replayed,
    Arrived,
}

impl Pending {
    fn arrived(&self) -> bool {
        match &self.way {
            Way::Held | Way::Replayed => false,
            Way::Sent(ticket) => ticket.arrived(),
            Way::Arrived => true,
        }
    }

    fn ticket(&self) -> Option<&Ticket> {
        if let Way::Sent(ticket) = &self.way { Some(ticket) } else { None }
    }
}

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
    /// Names this process among all of its agent, also to a later daemon that takes it over.
    run: String,
}

#[derive(Default)]
struct Conversation {
    transcript: Transcript,
    /// Whether a thread reads the status files of its background subagents (`watch_background_runs`).
    background_watched: bool,
    /// The view opened the conversation: its earlier turns are in and its process was started.
    loaded: bool,
    /// The transcript holds the earlier turns read from the agent's own history. `session.read` reads them without
    /// starting the process, so this is apart from `loaded`.
    history_read: bool,
    status: ConversationStatus,
    error: Option<String>,
    agent: Option<Agent>,
    process: Option<Process>,
    /// The agent this one takes over from, while its `session.switch` is under way. A process that starts then keeps it (`host::Meta`).
    replaces: Option<cut_switch::Replaces>,
    /// The running process's protocol state; replaced with each process.
    driver: Option<Box<dyn Fold>>,
    /// Open approvals: request id to what the answer needs (`Fold::held_for`).
    asking: BTreeMap<String, Value>,
    /// When the agent stops waiting for an answer (ms since the epoch), for the requests that have such a time.
    expiries: BTreeMap<String, u64>,
    /// The question that made the conversation wait. It stays while others come and go, until the next time it waits.
    waits_for: Option<String>,
    /// When each streaming item last went out.
    sent_at: HashMap<String, Instant>,
    /// Streaming items that changed since they last went out, and whether a flush for them is on its way: the last
    /// deltas of a burst would otherwise wait for the item's next change.
    unsent: HashSet<String>,
    flush_due: bool,
    /// The calls that went in before other items and that no client has yet: only the whole list says where they are, so they do not go out
    /// alone. When that list may go out again, and whether a thread waits for it.
    unplaced: HashSet<String>,
    list_after: Option<Instant>,
    list_due: bool,
    /// When the running turn started (ms since the epoch), and the live line's words as last published.
    turn_started_at: Option<u64>,
    activity: Option<String>,
    /// The mode before the last `set_permission_mode`, which a refusal puts back.
    mode_before: Option<String>,
    /// The mode the running agent confirmed, which lags a switch (`braking::brake`). Empty until it speaks, and again with each process.
    reported_mode: Option<String>,
    /// A share's command level owes codex a new mode, which it takes with a new process once the running turn ends (`mode_switch`).
    switch_at_turn_end: bool,
    /// What codex reported of its approval and sandbox, of the running process.
    approval: Option<codex_host::Approval>,
    /// How the codex process this daemon started was launched, kept to check the host's settings again at each turn.
    /// None for another agent, and for a process a restarted daemon took over: nothing says how that one was started.
    host_launch: Option<codex_host::HostLaunch>,
    /// Whether the host's own codex settings keep codex asking (`codex_host::check`). Computed off the state lock at the start of the process
    /// and of each turn. None until the first check.
    host_check: Option<codex_host::HostCheck>,
    /// The process whose replay runs, when the person stopped it and only the end of the replay tells whether a turn runs.
    stop_waits: Option<u64>,
    /// The models the agent listed. They stay across a restart of its process: the list is the same.
    models: Vec<ModelChoice>,
    /// The commands and skills the agent listed, kept across a restart like the models.
    commands: Vec<CommandChoice>,
    /// `commands` is from an earlier process, and the running one has not listed its own yet.
    commands_stale: bool,
    /// The permission modes the running agent offers, for an agent whose adapter has no fixed list (ACP).
    modes: Vec<ModeInfo>,
    /// The model and effort the running agent reported, for a session that never chose any.
    seen_model: Option<String>,
    seen_effort: Option<String>,
    /// What the agent last reported of its context use. They stay across a restart of its process: the conversation
    /// it resumes holds the same context.
    context_used: Option<u64>,
    context_window: Option<u64>,
    /// What the running process's extensions show, by their keys.
    statuses: BTreeMap<String, String>,
    widgets: BTreeMap<String, String>,
    /// When a change of those last went out, and whether one waits for `flush_unsent`: an extension can animate them.
    extension_ui_sent: Option<Instant>,
    extension_ui_due: bool,
    /// The status texts as of the last record. One can show or go when a shell does, with no word from the extension.
    statuses_seen: Vec<ExtensionText>,
    /// The agent left its conversation (`ModelNews::conversation_left`) and has not named the next one, so the slot still holds the id
    /// of the one it left.
    between_conversations: bool,
    leaving: Leaving,
    /// The running turn ran in a mode where the agent can leave the conversation by itself (`AgentAdapter::leaves_by_itself_in`).
    turn_may_leave: bool,
    /// The person's messages sent during such a turn. No record says whether the agent ran one before it left or in the new conversation,
    /// so a share's guests get them only once the turn ended in the conversation they share.
    held_from_guests: Vec<String>,
    /// The person's `!command` that runs now (`conversation.shell`).
    shell: Option<shell::Running>,
    /// A daemon that took over a hosted agent replays what it said while no daemon read it: the records fold as they
    /// came, but nothing goes out (no events, no replies, which the agent had already been sent) until it catches up.
    replaying: bool,
    /// The requests the fold made in a replay, each with the log offset of the record it made it for (`caught_up`).
    replay_requests: Vec<(u64, Value)>,
    /// A replay stamps its items with this, not with the time the daemon read them, so the turns keep their times and durations
    /// (t-dq3zdml1).
    replay_clock: ReplayClock,
    /// Finished `!command` runs the agent gets at the start of the next message.
    pending_shell: Vec<shell::Run>,
    /// Messages the agent may not have yet.
    pending: Vec<Pending>,
    /// The messages the agent has not shown it took, in the order they were sent. Kept past the turn's end: a stopped agent can
    /// hand them back after it.
    unread: Vec<Unread>,
    /// Messages a replay showed the agent handed back, until it catches up: the earlier daemon may have queued them already.
    handed_back: Vec<HandedBack>,
    /// Messages the agent never took, as items with `not_sent`. Apart from the transcript, which is what the agent knows;
    /// a file keeps them across a restart of the agent or the daemon (`unsent`).
    not_sent: Vec<Item>,
    /// The ids of the user items that came from a guest's approved proposal. One of them that went back as not sent is sent again
    /// as an approved message too: plain, and verbatim.
    approved_items: HashSet<String>,
    /// The stop that waits for the agent to end its turn.
    stopping: Option<u64>,
    /// The message that began this turn went back as not sent, so no turn was cut off.
    unbegun: bool,
    /// A queued prompt was taken and its write has not ended: no other one goes until it does (`queue::deliver_next`).
    queue_writing: bool,
    /// How often the queue was stopped or let go on (`queue::stop_changes`).
    stop_changes: u64,
    /// The item each queued prompt became when it left the queue, sent or not, by the prompt's id. A send that waits looks its own up.
    left_queue_as: HashMap<String, String>,
    /// What the finished turns changed in the checkout, and the snapshot the running turn began from.
    turns: turn_changes::Turns,
}

impl Conversation {
    /// Whether the agent may run its next message in another conversation than the one its slot holds. A replay has not yet shown all that
    /// the agent was sent. Without a process nothing waits: the next one resumes the conversation the slot holds.
    fn unsettled(&self) -> bool {
        self.process.is_some() && (self.replaying || self.between_conversations || self.waits_to_leave())
    }

    /// Whether the person's message `text` makes the agent leave the conversation, by the command list the running process sent last. The
    /// list of an earlier process does not count: the person can have deleted a command of theirs since.
    fn leaves(&self, text: &str) -> bool {
        let commands: &[CommandChoice] = if self.commands_stale { &[] } else { &self.commands };
        self.agent.is_some_and(|agent| agent.adapter().leaves_conversation(text, commands))
    }

    fn may_leave_by_itself(&self) -> bool {
        self.turn_may_leave || self.agent.is_some_and(|agent| agent.adapter().leaves_by_itself_in(self.reported_mode.as_deref()))
    }

    fn waits_to_leave(&self) -> bool {
        self.leaving.waiting(|text| self.leaves(text))
    }

    /// Keeps message `id` when its `text` may leave the conversation, also when it is a person's own command now: that can change before
    /// the agent runs it.
    fn sent_to_leave(&mut self, id: &str, text: &str) {
        if self.agent.is_some_and(|agent| agent.adapter().leaves_conversation(text, &[])) {
            self.leaving.sent(id, text);
        }
    }

    /// Whether item `id` came from a guest's approved proposal. The set is memory only; after a restart the unsent file still holds the
    /// text, and `plain_for_agent` put `KEEP_PLAIN` in front of every approved message. A person's own message that starts with it is
    /// at worst sent plain, which only turns off skill expansion.
    fn is_approved(&self, id: &str) -> bool {
        self.approved_items.contains(id) || self.not_sent.iter().any(|item| item.id == id && item.not_sent.as_ref().is_some_and(|unsent| unsent.text.starts_with(KEEP_PLAIN)))
    }

    /// How many finished `!command` runs go in front of the next plain message, which `send_item` takes for an approved guest message too.
    fn shell_waiting(&self) -> u32 {
        u32::try_from(self.pending_shell.len()).unwrap_or(u32::MAX)
    }

    fn end_turn(&mut self) {
        self.turn_started_at = None;
        self.activity = None;
        self.stopping = None;
        self.unbegun = false;
    }

    /// The agent took the message that reads `text`. When it is none of them, it is a template the agent wrote out. pi adds what it
    /// did to a message's images (`[Image: original 3000x2000, displayed at ...]`, one line each) below the text, only when it takes it.
    fn took(&mut self, text: &str) {
        let reads_as = |text: &str| self.unread.iter().position(|unread| unread.reads_as(text));
        let without_image_notes = || text.rsplit_once("\n\n[Image").and_then(|(sent, _)| reads_as(sent));
        let at = reads_as(text).or_else(without_image_notes).or_else(|| self.unread.iter().position(Unread::is_command));
        if let Some(at) = at {
            self.unread.remove(at);
        }
    }

    /// Takes the messages whose `texts` the agent handed back out of the transcript, in the order they were sent. The agent can hold
    /// them in another order. Of two messages with the same text the later one is back: the agent takes the earlier one first. The
    /// texts left over are the templates it wrote out, and then ones that Ktrlr did not send.
    fn take_handed_back(&mut self, texts: &[String]) -> Vec<HandedBack> {
        let mut back = HashSet::new();
        let mut others = Vec::new();
        for text in texts.iter().rev() {
            match self.unread.iter().rposition(|unread| !back.contains(&unread.id) && unread.reads_as(text)) {
                Some(at) => drop(back.insert(self.unread[at].id.clone())),
                None => others.push(text),
            }
        }
        let mut strays = Vec::new();
        for text in others.into_iter().rev() {
            match self.unread.iter().find(|unread| unread.is_command() && !back.contains(&unread.id)) {
                Some(unread) => drop(back.insert(unread.id.clone())),
                None => strays.push(text),
            }
        }
        let messages = self.take_unread(&back);
        let place = self.record_place();
        let stray = |(n, text): (usize, &String)| {
            let draft = Draft { text: text.clone(), attachments: Vec::new() };
            HandedBack {
                message: Unread { id: format!("returned-{place}-{n}"), draft, runs: Vec::new(), verbatim: text.starts_with(KEEP_PLAIN), text: text.clone() },
                not_queued: Some(queue::NOT_OURS.to_owned()),
            }
        };
        let strays: Vec<HandedBack> = strays.into_iter().enumerate().map(stray).collect();
        messages.into_iter().chain(strays).collect()
    }

    /// As `take_handed_back`, for texts the fold held on to. One that the person has back already is no longer among the unread.
    fn take_refused(&mut self, mut texts: Vec<String>) -> Vec<HandedBack> {
        texts.retain(|text| self.unread.iter().any(|unread| unread.reads_as(text)));
        self.take_handed_back(&texts)
    }

    /// Takes the unread messages `ids` out of the conversation, in the order they were sent.
    fn take_unread(&mut self, ids: &HashSet<String>) -> Vec<HandedBack> {
        let (messages, unread): (Vec<Unread>, Vec<Unread>) = std::mem::take(&mut self.unread).into_iter().partition(|unread| ids.contains(&unread.id));
        self.unread = unread;
        self.pending.retain(|p| !ids.contains(&p.id));
        self.transcript.retain(|item| !ids.contains(&item.id));
        messages.into_iter().map(|message| HandedBack { message, not_queued: None }).collect()
    }

    /// Takes the messages that a stop made the agent drop out of the conversation. Also answers whether the stop ended the turn with that:
    /// the agent had not begun one, and dropped the oldest message it had, so it will report no end. One sent after the stop that it still
    /// has begins the next turn, so the conversation goes on working and only the stop is over.
    fn take_dropped(&mut self, dropped: Dropped) -> (Vec<HandedBack>, bool) {
        let ids: HashSet<String> = dropped.messages.into_iter().collect();
        let never_began = !dropped.in_turn && self.unread.first().is_some_and(|oldest| ids.contains(&oldest.id));
        ids.iter().for_each(|id| self.leaving.lost(id));
        let back = self.take_unread(&ids);
        if never_began && !self.unread.is_empty() {
            self.stopping = None;
            return (back, false);
        }
        (back, never_began && in_turn(self.status))
    }

    /// Takes the messages the fold holds until the agent is ready out of the conversation, for its next process.
    fn take_held(&mut self) -> Vec<HandedBack> {
        self.take_held_after(0)
    }

    /// Takes the messages the fold holds out of the conversation, but leaves the first `keep`, one of which then begins the turn that any began.
    fn take_held_after(&mut self, keep: usize) -> Vec<HandedBack> {
        let mut held_yet = 0;
        let (mut held, mut pending): (Vec<Pending>, Vec<Pending>) = std::mem::take(&mut self.pending).into_iter().partition(|p| {
            held_yet += usize::from(matches!(p.way, Way::Held));
            matches!(p.way, Way::Held) && held_yet > keep
        });
        if let Some(first) = pending.iter_mut().find(|p| matches!(p.way, Way::Held)) {
            held.iter_mut().for_each(|p| first.began |= std::mem::take(&mut p.began));
        }
        self.pending = pending;
        let mut messages = Vec::new();
        for Pending { id, began, draft, runs, .. } in held {
            self.leaving.lost(&id);
            self.transcript.retain(|item| item.id != id);
            self.unbegun |= began;
            let message = Unread { verbatim: self.approved_items.contains(&id), text: draft.text.clone(), id, draft, runs };
            messages.push(HandedBack { message, not_queued: None });
        }
        messages
    }

    /// Names the record that is applied now, the same in a later daemon's replay of it.
    fn record_place(&self) -> String {
        let link = self.process.as_ref().and_then(|p| p.host.as_ref());
        let hosted = link.and_then(|link| Some(format!("{}-{}", link.dir.file_name()?.to_string_lossy(), link.noting_offset())));
        hosted.unwrap_or_else(sessions::new_uuid)
    }

    /// The rows that wait for the agent, which its own record of the conversation does not have: the messages and the `!command` runs.
    ///
    /// Each of them, also one a replay has as arrived: the notes have a reply at the offset before the record it answers, so a message
    /// that the last page released counts as arrived before that page.
    fn take_waiting_rows(&mut self) -> (Vec<Item>, bool) {
        let runs = self.pending_shell.iter().chain(self.pending.iter().flat_map(|p| &p.runs)).map(|run| &run.row);
        let ids: HashSet<&String> = self.pending.iter().map(|p| &p.id).chain(runs).chain(self.shell.as_ref().map(|running| &running.row)).collect();
        // A replay has no runs, only the rows its notes put back, and before the agent has loaded they are all of this process.
        self.transcript.take_waiting(|item| ids.contains(&item.id) || self.replaying && item.id.starts_with(shell::ROW))
    }

    /// The messages the agent refused or never started go back to the person with the ones still on their way when the process ends.
    fn keep_unused(&mut self) {
        let Some(driver) = &mut self.driver else { return };
        let (refused, unstarted) = (driver.take_refused_at_end(), driver.take_unstarted().into_iter().collect());
        let mut back = self.take_refused(refused);
        back.extend(self.take_unread(&unstarted));
        if self.replaying {
            // The rest of the notes can say that an earlier daemon gave one back already.
            self.handed_back.extend(back);
            return;
        }
        let pending = back.into_iter().map(|HandedBack { message: Unread { id, draft, runs, .. }, .. }| Pending { id, began: false, draft, runs, way: Way::Arrived });
        self.pending.splice(0..0, pending);
    }

    /// The messages in the agent's pipe that it has not read. None for a daemon's own child, whose pipe tells nothing.
    fn waits_in_pipe(&self) -> bool {
        self.process.as_ref().is_some_and(|process| process.host.is_some()) && self.pending.iter().filter_map(Pending::ticket).any(|ticket| !ticket.arrived())
    }

    /// Kills an agent that is about to end with a message unread. The message goes back to the person as not sent, and the SIGTERM of a
    /// normal end could wake the agent up to read it after all: sent again, it would run twice. `state_once_read` gave it time to read.
    fn kill_if_unread(&self) {
        let Some(process) = self.process.as_ref().filter(|_| self.waits_in_pipe()) else { return };
        process.stdin.close();
        let frozen = group::Frozen::new(process.pid);
        // Under the state lock, so it is short: long enough for the group to stand still and for a write that ran to be over.
        std::thread::sleep(STANDS_STILL);
        if self.pending.iter().filter_map(Pending::ticket).any(|ticket| ticket.unread().is_some_and(|unread| unread > 0)) {
            frozen.kill();
        }
    }

    /// Takes the process, which ends or is replaced, with its driver. A replay of what it said ends with it, and what the view held
    /// before a history that did not come in whole is back.
    fn take_process(&mut self) -> Option<Process> {
        // First: what the next one gives back no longer tells whether it waits in the pipe.
        self.kill_if_unread();
        self.keep_unused();
        if let Some(before) = self.driver.take().and_then(|mut driver| driver.take_unloaded()) {
            let (waiting, _) = self.take_waiting_rows();
            self.transcript = Transcript { restarted: true, ..before };
            self.transcript.put_last(waiting);
        }
        self.replaying = false;
        self.stop_waits = None;
        self.replay_requests.clear();
        self.statuses.clear();
        self.widgets.clear();
        self.process.take()
    }

    /// Takes the process away between turns, for a setting that only a new one takes. A question it still asked ends with it. Answers
    /// whether the items changed too.
    fn take_process_between_turns(&mut self) -> (Option<Process>, bool) {
        let Some(process) = self.take_process() else { return (None, false) };
        self.asking.clear();
        let (_, changed) = self.end_with_process();
        (Some(process), changed)
    }

    /// Takes in what the agent's extensions changed of what they show. Answers whether anything looks different now.
    fn show_extension_ui(&mut self, changes: Vec<ExtensionUi>) -> bool {
        let mut moved = false;
        for change in changes {
            let (shown, key, text) = match change {
                ExtensionUi::Status { key, text } => (&mut self.statuses, key, text),
                ExtensionUi::Widget { key, text } => (&mut self.widgets, key, text),
            };
            moved |= match text {
                Some(_) if shown.len() >= MAX_EXTENSION_TEXTS && !shown.contains_key(&key) => false,
                Some(text) => shown.insert(key, text.clone()).as_ref() != Some(&text),
                None => shown.remove(&key).is_some(),
            };
        }
        moved
    }

    /// The status texts of the agent's extensions, without one that only counts the background shells the conversation shows itself.
    fn shown_statuses(&self) -> Vec<ExtensionText> {
        let mut texts = extension_texts(&self.statuses);
        texts.retain(|status| !pi::shells::repeats(&self.transcript, &status.text));
        texts
    }

    /// Tells the fold of `record`, which goes to the agent past it. An approval it answers is no longer open.
    fn follow_sent(&mut self, record: &Value) {
        let Some(answered) = self.driver.as_mut().and_then(|driver| driver.replay_sent(record)) else { return };
        if self.asking.remove(&answered).is_none() {
            return;
        }
        let refused = self.driver.as_ref().is_some_and(|driver| driver.refused(record));
        if let Some(tool) = self.transcript.items.iter_mut().filter_map(|i| i.tool.as_mut()).find(|t| t.request.as_deref() == Some(answered.as_str())) {
            tool.request = None;
            if tool.status == ToolStatus::Asking {
                tool.status = if refused { ToolStatus::Denied } else { allowed(tool) };
            }
        }
        if self.asking.is_empty() && self.status == ConversationStatus::Blocked {
            self.status = self.unblocked();
        }
    }

    /// Whether it waits for an answer that no turn asked for, such as an extension's dialog at the start.
    fn asks_outside_turn(&self) -> bool {
        self.status == ConversationStatus::Blocked && self.turn_started_at.is_none()
    }

    /// Whether a turn runs. A question that no turn asked waits without one, so nothing would be cut off.
    fn turn_runs(&self) -> bool {
        in_turn(self.status) && !self.asks_outside_turn()
    }

    /// Whether a turn runs now. A replay shows the turns of before, and the agent can be idle by now.
    fn is_in_known_turn(&self) -> bool {
        self.turn_runs() && !self.replaying
    }

    /// The status once the turn is over: a question the agent still waits on stays open.
    fn after_turn(&self) -> ConversationStatus {
        let still_asks = !self.asking.is_empty() && self.driver.as_ref().is_some_and(|driver| driver.questions_outlive_turns());
        if still_asks { ConversationStatus::Blocked } else { ConversationStatus::Idle }
    }

    /// The status once nothing waits for an answer: the turn that asked goes on, and what asked outside a turn leaves none.
    fn unblocked(&self) -> ConversationStatus {
        if self.turn_started_at.is_some() { ConversationStatus::Working } else { ConversationStatus::Idle }
    }

    /// Closes the requests whose time passed by `now`, without a word to the agent, which went on by itself. Answers their items.
    fn expire(&mut self, now: u64) -> Vec<Item> {
        self.expiries.retain(|request, _| self.asking.contains_key(request));
        let due: Vec<(String, u64)> = self.expiries.iter().filter(|(_, at)| **at <= now).map(|(request, at)| (request.clone(), *at)).collect();
        let mut closed = Vec::new();
        for (request, at) in due {
            self.expiries.remove(&request);
            self.asking.remove(&request);
            if let Some(driver) = self.driver.as_mut() {
                driver.closed(&request);
            }
            let Some(item) = self.transcript.items.iter_mut().find(|i| i.tool.as_ref().is_some_and(|t| t.request.as_deref() == Some(request.as_str()))) else { continue };
            let tool = item.tool.as_mut().expect("found by its tool");
            (tool.status, tool.request, tool.output) = (ToolStatus::Lost, None, EXPIRED.to_owned());
            stamp(item, at);
            closed.push(item.clone());
        }
        if !closed.is_empty() {
            if self.asking.is_empty() && self.status == ConversationStatus::Blocked {
                self.status = self.unblocked();
            }
            self.refresh_activity();
        }
        closed
    }

    /// Ends the turn and gives back the messages on their way, when the process is gone. Answers the status before, and
    /// whether the items changed.
    fn end_with_process(&mut self) -> (ConversationStatus, bool) {
        let between_turns = self.asks_outside_turn();
        let was = std::mem::replace(&mut self.status, ConversationStatus::Stopped);
        let back = self.give_back(ENDED_UNREAD, |_| true);
        let cut = self.end_cut_off_turn(if self.unbegun || between_turns { ConversationStatus::Idle } else { was }, now_ms());
        self.end_turn();
        self.unread.clear();
        self.turn_may_leave = false;
        self.held_from_guests.clear();
        let restored = std::mem::take(&mut self.transcript.restarted);
        (was, back || cut || restored)
    }

    /// Takes the pending messages `which` picks out of the transcript and keeps them as not sent. Answers whether any were.
    fn give_back(&mut self, reason: &str, which: impl Fn(&Pending) -> bool) -> bool {
        let (back, keep): (Vec<Pending>, Vec<Pending>) = std::mem::take(&mut self.pending).into_iter().partition(which);
        self.pending = keep;
        let any = !back.is_empty();
        self.unbegun |= back.iter().any(|pending| pending.began);
        let mut runs = Vec::new();
        for mut pending in back {
            self.leaving.lost(&pending.id);
            let shown = self.transcript.get(&pending.id).cloned();
            self.transcript.retain(|item| item.id != pending.id);
            self.unread.retain(|unread| unread.id != pending.id);
            runs.append(&mut pending.runs);
            // A skill or command the person typed shows as its own kind of row; given back, it is their words again.
            let started_at = shown.as_ref().and_then(|item| item.started_at);
            let mut item =
                shown.filter(|item| item.kind == ItemKind::User).unwrap_or_else(|| Item { started_at, text: pending.draft.text.clone(), ..adapter::item(pending.id.clone(), ItemKind::User) });
            item.not_sent = Some(NotSent { reason: reason.to_owned(), hint: None, text: pending.draft.text, attachments: pending.draft.attachments });
            self.not_sent.push(item);
        }
        self.pending_shell.splice(0..0, runs);
        any
    }

    /// Takes the unsent messages that the agent's own record ends with, as the messages they are. Only what stands after the agent's last
    /// words and is no older than the unsent message counts: the same words can also be an earlier message. Without a time it stays unsent,
    /// because a message that shows twice is better than one that is lost.
    fn take_recorded(&mut self, record: &Transcript) -> Vec<Item> {
        let answered = record.items.iter().rposition(|item| matches!(item.kind, ItemKind::Assistant | ItemKind::Tool)).map_or(0, |last| last + 1);
        let mut open: Vec<&Item> = record.items[answered..].iter().filter(|item| item.kind == ItemKind::User).collect();
        let has = |unsent: &Item| {
            let since = |item: &Item| record.recorded_at.get(&item.id).zip(unsent.started_at).is_some_and(|(recorded, sent)| *recorded >= sent);
            let at = open.iter().position(|item| item.text == unsent.text && item.images.len() == unsent.images.len() && since(item));
            at.map(|at| open.remove(at)).is_some()
        };
        let (sent, unsent) = std::mem::take(&mut self.not_sent).into_iter().partition(has);
        self.not_sent = unsent;
        let sent: Vec<Item> = sent;
        sent.into_iter().map(|item| Item { not_sent: None, ..item }).collect()
    }

    /// Says on the unsent messages `which` picks what became of the agent, in the words of the conversation's own error.
    fn hint_unsent(&mut self, hint: &str, which: impl Fn(&Item) -> bool) {
        for not_sent in self.not_sent.iter_mut().filter(|item| which(item)).filter_map(|item| item.not_sent.as_mut()) {
            not_sent.hint = Some(hint.to_owned());
        }
    }

    /// Keeps back the new nested calls that a client would put in the wrong place. One at the end of the transcript is among them when a
    /// message of this turn was not sent: `items` has that message after the calls, and a client already shows it before them.
    fn hold_unplaced(&mut self) {
        let nested = std::mem::take(&mut self.transcript.nested);
        if self.replaying {
            return;
        }
        let is_unsent_in_turn = self.turn_started_at.is_some_and(|turn| self.not_sent.iter().any(|item| item.started_at > Some(turn)));
        self.unplaced.extend(nested.into_iter().filter(|(_, before_others)| *before_others || is_unsent_in_turn).map(|(id, _)| id));
    }

    /// The transcript with the messages that were not sent where the person wrote them. What was read back from the agent's own
    /// history is older than any of them, and its messages carry no time, also the history that codex's or an ACP agent's process answers (`apply`).
    fn items(&self) -> Vec<Item> {
        let mut items = self.transcript.items.clone();
        let history = items.iter().rposition(|item| item.started_at.is_none()).map_or(0, |last| last + 1);
        for unsent in &self.not_sent {
            let is_nested = |item: &Item| item.tool.as_ref().is_some_and(|tool| tool.nested_in.is_some());
            let later = |mine: u64| items[history..].iter().position(|item| !is_nested(item) && item.started_at.is_some_and(|other| other > mine));
            let at = unsent.started_at.and_then(later).map_or(items.len(), |at| history + at);
            items.insert(at, unsent.clone());
        }
        items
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
                adapter::lose_subagents(tool);
            }
            stamp(item, now);
            changed = true;
        }
        changed |= pi::background::agent_gone(&mut self.transcript);
        changed |= pi::shells::lose(&mut self.transcript);
        changed |= !self.mark_subagents(self.calls_with_subagents()).is_empty();
        if in_turn(was) {
            let id = format!("cut-off-{now}");
            let event = HarnessEvent { kind: EventKind::Interrupted, summary: CUT_OFF.to_owned(), failed: false };
            self.transcript.entry(&id, || Item { event: Some(event), started_at: Some(now), ended_at: Some(now), ..adapter::item(id.clone(), ItemKind::Event) });
            changed = true;
        }
        changed
    }

    fn calls_with_subagents(&self) -> BTreeSet<String> {
        self.transcript.items.iter().filter(|item| item.tool.as_ref().is_some_and(|tool| !tool.subagents.is_empty())).map(|item| item.id.clone()).collect()
    }

    /// Says on each subagent of `calls` whether `conversation.subagent_stop` can stop it now, and whether `conversation.subagent_show` knows its
    /// transcript. Answers the ids of the items this changed.
    fn mark_subagents(&mut self, calls: BTreeSet<String>) -> Vec<String> {
        let mut changed = Vec::new();
        for call in calls {
            let Some(tool) = self.transcript.get(&call).and_then(|item| item.tool.as_ref()).filter(|tool| !tool.subagents.is_empty()) else { continue };
            let mark = |child: &Subagent| {
                let (can_stop, stop_note) = match self.can_stop_subagent(&call, &child.id) {
                    _ if !child.status.open() => (false, None),
                    Ok(()) => (true, None),
                    Err(note) => (false, Some(note)),
                };
                Subagent { can_stop, stop_note, has_transcript: self.transcript.runs.source_of(&call, &child.id).is_some(), ..child.clone() }
            };
            let marked: Vec<Subagent> = tool.subagents.iter().map(mark).collect();
            if tool.subagents == marked {
                continue;
            }
            if let Some(tool) = self.transcript.get_mut(&call).and_then(|item| item.tool.as_mut()) {
                tool.subagents = marked;
            }
            changed.push(call);
        }
        changed
    }

    fn can_stop_subagent(&self, call: &str, child: &str) -> Result<(), String> {
        match self.driver.as_ref().filter(|_| self.process.is_some()) {
            Some(driver) => driver.can_stop_subagent(&self.transcript, call, child),
            None => Err(self.not_running()),
        }
    }

    fn not_running(&self) -> String {
        format!("{} is not running. Start it again to stop this subagent.", self.agent.map_or("The agent", Agent::as_str))
    }

    /// The live line's words for `items` in `status`: what the agent does between its steps, else its step.
    fn live_words(&self, status: ConversationStatus, items: &[Item]) -> Option<String> {
        let doing = self.driver.as_ref().and_then(|driver| driver.doing()).filter(|_| status == ConversationStatus::Working);
        doing.map(str::to_owned).or_else(|| activity(status, self.agent, items))
    }

    /// The live line's words now; whether they changed since they last went out.
    fn refresh_activity(&mut self) -> bool {
        let words = self.live_words(self.status, &self.transcript.items);
        if words.is_none() {
            self.stopping = None;
        }
        let words = if self.stopping.is_some() { Some("Stopping".to_owned()) } else { words };
        let moved = words != self.activity;
        self.activity = words;
        moved
    }
}

/// Tells when the records of a replay happened (ms since the epoch).
#[derive(Default)]
struct ReplayClock {
    /// The newest time a record or a noted item carried.
    newest: u64,
    /// When an earlier daemon applied the next record.
    noted: Option<u64>,
    /// When the agent last wrote to its log, once the replay is past the last time an earlier daemon kept.
    last_write: Option<u64>,
    /// The agent's records carry times of their own (`Adapter::dates_records`), so its log's last write is no time for one that
    /// carries none: the record's own times and that write do not mix.
    dated: bool,
}

impl ReplayClock {
    /// When `record` happened: its own `timestamp` when it has one, else when a daemon applied it. claude stamps its user and
    /// assistant records but not its stream events or system records, so one of those that no daemon saw takes the record before.
    fn at(&mut self, record: &Value) -> u64 {
        let noted = self.noted.take();
        if let Some(at) = record_time(record) {
            self.newest = self.newest.max(at);
        } else if let Some(at) = noted {
            self.newest = self.newest.max(at);
            return at;
        } else if let Some(at) = self.last_write.filter(|_| !self.dated) {
            return self.newest.max(at);
        }
        if self.newest == 0 { now_ms() } else { self.newest }
    }
}

fn record_time(record: &Value) -> Option<u64> {
    record["timestamp"].as_str().and_then(|t| t.parse::<jiff::Timestamp>().ok()).and_then(|t| u64::try_from(t.as_millisecond()).ok())
}

fn epoch_ms(at: std::time::SystemTime) -> Option<u64> {
    at.duration_since(std::time::UNIX_EPOCH).ok().map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn now_ms() -> u64 {
    epoch_ms(std::time::SystemTime::now()).unwrap_or(0)
}

/// The mark a turn gets when the agent's process ended inside it: a restart, a crash or a stop.
const CUT_OFF: &str = "Interrupted: the agent stopped before its turn ended";

/// The most statuses, and the most widgets, a conversation holds: each change goes to every client with all of them.
const MAX_EXTENSION_TEXTS: usize = 32;

/// What a question says that the agent stopped waiting on.
const EXPIRED: &str = "Expired: nobody answered in time";

fn cut_off_before_input(item: &Item) -> bool {
    item.tool.as_ref().is_some_and(|t| matches!(t.status, ToolStatus::Running | ToolStatus::Asking) && t.output.is_empty() && t.input.as_object().is_none_or(Map::is_empty))
}

/// Marks when an item and its subagents started and when they settled, as the daemon sees them happen. Answers whether any
/// of them did now.
fn stamp(item: &mut Item, now: u64) -> bool {
    let mut moved = false;
    let mut mark = |at: &mut Option<u64>, time: u64| {
        moved |= at.is_none();
        at.get_or_insert(time);
    };
    mark(&mut item.started_at, now);
    for child in item.tool.iter_mut().flat_map(|tool| &mut tool.subagents) {
        if child.status != SubagentStatus::Queued {
            // Its end can have come first, with a time of its own.
            mark(&mut child.started_at, child.ended_at.map_or(now, |end| end.min(now)));
        }
        if !child.status.open() {
            mark(&mut child.ended_at, now);
        }
    }
    let settled = !item.streaming && item.tool.as_ref().is_none_or(|t| !matches!(t.status, ToolStatus::Running | ToolStatus::Asking));
    if settled {
        mark(&mut item.ended_at, now);
    }
    moved
}

/// The times of the tool calls in `items`, for `host::Kept`.
fn run_times(items: &[Item]) -> BTreeMap<String, host::RunTimes> {
    let calls = items.iter().filter_map(|item| Some((item, item.tool.as_ref()?)));
    calls
        .map(|(item, tool)| {
            let subagents = tool.subagents.iter().map(|child| (child.id.clone(), (child.started_at, child.ended_at))).collect();
            (item.id.clone(), host::RunTimes { started_at: item.started_at, ended_at: item.ended_at, subagents })
        })
        .collect()
}

/// Gives `item`, read back from the agent's transcript, the times an earlier daemon kept.
fn restore_times(item: &mut Item, kept: &BTreeMap<String, host::RunTimes>) {
    let Some((times, tool)) = kept.get(&item.id).zip(item.tool.as_mut()) else { return };
    (item.started_at, item.ended_at) = (times.started_at, times.ended_at);
    for child in &mut tool.subagents {
        if let Some((started_at, ended_at)) = times.subagents.get(&child.id) {
            (child.started_at, child.ended_at) = (*started_at, *ended_at);
        }
    }
}

/// What the agent does now, in words for the live status line; None while no turn runs.
fn activity(status: ConversationStatus, agent: Option<Agent>, items: &[Item]) -> Option<String> {
    match status {
        ConversationStatus::Stopped | ConversationStatus::Idle => None,
        ConversationStatus::Starting => Some(format!("Starting {}", agent.map_or("the agent", Agent::as_str))),
        ConversationStatus::Blocked => Some("Waiting for your answer".to_owned()),
        ConversationStatus::Working => {
            let since_message = items.iter().rev().take_while(|i| i.kind != ItemKind::User).find_map(live_step);
            // A call that a tool makes after the message stands with its caller, before the message.
            let nested = || items.iter().rev().filter(|i| i.tool.as_ref().is_some_and(|t| t.nested_in.is_some())).find_map(live_step);
            Some(since_message.or_else(nested).unwrap_or_else(|| "Working".to_owned()))
        }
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

/// One conversation: an agent of a session, by its name.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ConvKey {
    session: String,
    agent: String,
}

impl ConvKey {
    pub(crate) fn new(session: &str, agent: &str) -> ConvKey {
        ConvKey { session: session.to_owned(), agent: agent.to_owned() }
    }

    pub(crate) fn session(&self) -> &str {
        &self.session
    }

    pub(crate) fn agent(&self) -> &str {
        &self.agent
    }

    /// The conversation's name in logs.
    fn address(&self) -> String {
        format!("conversation/{}/{}", self.session, self.agent)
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

/// The name a session's own agent signs a review or a memory with: the calling agent's driver (`caller_agent` is its name in the session).
pub(crate) fn author_name(state: &State, session: &Session, caller_agent: Option<&str>) -> Option<String> {
    let rows = agent_rows::rows(state, &session.id);
    let calling = caller_agent.and_then(|name| rows.iter().find(|row| row.name == name && row.state != AgentState::Closed));
    // A person's shell or an outside client names no agent: the review or memory signs as the agent that was active last.
    let agent = calling.or_else(|| agent_rows::last_active(&rows))?;
    Some(agent_rows::driver_of(agent).to_lowercase())
}

/// The name an agent's terminal goes by: its driver's, so a renamed binary's tab still reads as its agent, else its
/// program's.
pub(crate) fn terminal_name(identity: Option<&Identity>, command: &str) -> String {
    identity.map_or_else(|| agent_name(command), |identity| identity.driver.clone())
}

/// The conversation ids the agents of `rows` hold, but `except`'s: an agent's newest conversation must not be one of them.
fn held_ids(rows: &[AgentRecord], except: &ConvKey) -> Vec<String> {
    rows.iter().filter(|row| row.session != except.session || row.name != except.agent).filter_map(|row| row.conversation.clone()).collect()
}

/// The conversation ids every other agent on this machine holds. Sessions share folders (the chats of a workspace, `--path`), so the
/// agents of one session are not enough.
fn held_by_others(inner: &Inner, except: &ConvKey) -> Vec<String> {
    let state = inner.state();
    let rows: Vec<AgentRecord> = state.sessions.list().unwrap_or_default().iter().flat_map(|session| agent_rows::rows(&state, &session.id)).collect();
    held_ids(&rows, except)
}

/// A conversation, with the agent it belongs to.
pub(crate) struct Slot {
    key: ConvKey,
    /// The stored session record.
    session: Session,
    /// The agent's row as it was when the slot was made.
    agent: AgentRecord,
    /// The command this conversation's agent runs. For a chat's agent it is the workspace's command for its driver.
    command: String,
    /// What that command runs.
    identity: Option<Identity>,
}

impl Slot {
    pub(crate) fn agent(&self) -> Option<Agent> {
        Agent::stored(self.identity.as_ref())
    }

    /// The conversation id the agent holds.
    pub(crate) fn conversation(&self) -> Option<&str> {
        self.agent.conversation.as_deref()
    }

    pub(crate) fn view(&self) -> AgentView {
        agent_rows::view_of(&self.agent)
    }

    /// The agent's name in the session.
    pub(crate) fn agent_name(&self) -> &str {
        &self.key.agent
    }

    /// The agent's name for a message: its driver's, else its command's program.
    fn program(&self) -> String {
        self.identity.as_ref().map_or_else(|| program(&self.command), |identity| identity.driver.clone())
    }
}

/// What agent `row` of `session` runs: its own command and identity. A chat's agent runs its workspace's command for its driver.
fn runs_of(inner: &Arc<Inner>, session: &Session, row: &AgentRecord) -> (String, Option<Identity>) {
    let (command, identity) = agent_rows::runs(row);
    match session.kind {
        Kind::Code => (command, identity),
        Kind::Chat => (crate::chats::command(inner, session, row).unwrap_or_default(), identity),
    }
}

/// The conversation of agent `named` of `session`. The ops name the agent they act on (`agent_address`); with no name the session must have
/// one agent that is not closed, or the call fails and lists them. An agent terminal that runs with no row is adopted first.
fn slot(inner: &Arc<Inner>, session: &Session, named: Option<&str>) -> Result<Slot, RpcError> {
    let mut rows = agent_rows::rows(&inner.state(), &session.id);
    let open = |rows: &[AgentRecord]| -> Vec<AgentRecord> { rows.iter().filter(|row| row.state != AgentState::Closed).cloned().collect() };
    let missing = |rows: &[AgentRecord]| match named {
        Some(name) => rows.iter().all(|row| row.name != name || row.state == AgentState::Closed),
        None => open(rows).is_empty(),
    };
    if missing(&rows) {
        let live = agent_sessions::live_terminals(inner, session);
        let wanted: Vec<Terminal> = live.into_iter().filter(|t| named.is_none_or(|name| t.labels.get(TERMINAL_LABEL).is_some_and(|n| n == name))).collect();
        if agent_rows::adopt_live(&mut inner.state(), session, &wanted) {
            rows = agent_rows::rows(&inner.state(), &session.id);
        }
    }
    let open = open(&rows);
    let row = match named {
        Some(name) => open.iter().find(|row| row.name == name),
        None if open.len() > 1 => return Err(agent_address::ambiguous(&session.id, &open.iter().map(|row| row.name.as_str()).collect::<Vec<_>>())),
        None => open.first(),
    };
    let Some(row) = row.cloned() else {
        return Err(RpcError::new(
            ErrorKind::NotFound,
            match named {
                Some(name) => format!("session {} has no agent {name}", session.id),
                None => format!("session {} has no agent", session.id),
            },
        )
        .hint("name one of the session's agents"));
    };
    let (command, identity) = runs_of(inner, session, &row);
    Ok(Slot { key: ConvKey::new(&session.id, &row.name), session: session.clone(), agent: row, command, identity })
}

/// The live terminal that runs conversation `key`'s agent.
fn slot_terminal<'a>(terminals: &'a [Terminal], key: &ConvKey) -> Option<&'a Terminal> {
    agent_sessions::agent_terminal(terminals, &key.agent)
}

/// Every conversation runtime on this machine, under the state lock.
#[derive(Default)]
pub struct Conversations {
    by_key: BTreeMap<ConvKey, Conversation>,
    /// Conversations whose queue the person stopped before they answered an ask: the late answer goes out, and the queue waits on.
    answered_since_stop: std::collections::BTreeSet<ConvKey>,
}

impl Conversations {
    /// The status a session shows for the agent `agent` that runs in the conversation view, as an agent terminal's status word.
    pub(crate) fn session_status(&self, session: &str, agent: &str) -> Option<&'static str> {
        self.by_key.get(&ConvKey::new(session, agent)).and_then(|c| c.status.session_status())
    }

    /// `session_status` for an alert: a conversation that starts is idle, not working, so the turn it has not begun does not end with a "finished".
    pub(crate) fn alert_status(&self, session: &str, agent: &str) -> Option<&'static str> {
        match self.by_key.get(&ConvKey::new(session, agent))?.status {
            ConversationStatus::Starting => Some("idle"),
            status => status.session_status(),
        }
    }

    /// Whether the agent `agent` waits for an answer that no turn asked for, so that none has finished once it is given.
    pub(crate) fn asks_outside_turn(&self, session: &str, agent: &str) -> bool {
        self.by_key.get(&ConvKey::new(session, agent)).is_some_and(Conversation::asks_outside_turn)
    }

    /// `asks_outside_turn` of an agent that waits, and None for one that does not (`SessionAgent::outside_turn`).
    pub(crate) fn waits_outside_turn(&self, session: &str, agent: &str) -> Option<bool> {
        self.by_key.get(&ConvKey::new(session, agent)).filter(|c| c.status == ConversationStatus::Blocked).map(Conversation::asks_outside_turn)
    }

    /// What the agent `agent` waits for the person to answer, in words: its questions, or the tool it wants to run.
    pub(crate) fn question(&self, session: &str, agent: &str) -> Option<String> {
        let conversation = self.by_key.get(&ConvKey::new(session, agent)).filter(|c| c.status == ConversationStatus::Blocked)?;
        let tool = conversation.transcript.items.iter().rev().filter_map(|i| i.tool.as_ref()).find(|t| t.status == ToolStatus::Asking)?;
        question_of(tool)
    }

    /// Names what the agent `agent` waits for (`SessionAgent::wait`).
    pub(crate) fn wait(&self, session: &str, agent: &str) -> Option<String> {
        self.by_key.get(&ConvKey::new(session, agent)).filter(|c| c.status == ConversationStatus::Blocked)?.waits_for.clone()
    }

    /// Whether the replay of what the agent said before this daemon started still runs, so that nobody can tell yet if it waits.
    pub(crate) fn is_replaying(&self, session: &str, agent: &str) -> bool {
        self.by_key.get(&ConvKey::new(session, agent)).is_some_and(|c| c.replaying)
    }

    fn keys_of(&self, session: &str) -> Vec<ConvKey> {
        self.by_key.keys().filter(|k| k.session == session).cloned().collect()
    }

    /// Ends each of the session's conversation processes and marks it stopped, keeping its items. The next view of a
    /// started session loads it again, which starts its process. Answers the conversations that were running.
    fn stop(&mut self, session: &str) -> Vec<(ConvKey, bool)> {
        let mut stopped = Vec::new();
        for key in self.keys_of(session) {
            let Some(conversation) = self.by_key.get_mut(&key) else { continue };
            conversation.loaded = false;
            let Some(process) = conversation.take_process() else { continue };
            stop_process(Some(process));
            conversation.asking.clear();
            let (_, changed) = conversation.end_with_process();
            stopped.push((key, changed));
        }
        stopped
    }
}

/// The longest question a session row and a notification carry. The conversation has the whole of it.
const QUESTION_CHARS: usize = 500;

fn question_of(tool: &ktrlr_ops::agent::conversation::ToolCall) -> Option<String> {
    let asked: Vec<&str> = tool.input["questions"].as_array().into_iter().flatten().filter_map(|q| q["question"].as_str()).filter(|q| !q.is_empty()).collect();
    let text = if !asked.is_empty() {
        asked.join("\n")
    } else if tool.name.is_empty() {
        return None;
    } else {
        match ["command", "file_path", "description", "path"].iter().find_map(|key| tool.input[key].as_str()) {
            Some(subject) => format!("Allow {}: {subject}", tool.name),
            None => format!("Allow {}?", tool.name),
        }
    };
    Some(clip_words(&text, QUESTION_CHARS))
}

const ENDED_UNREAD: &str = "The agent ended before it read this message.";
const NEVER_READ: &str = "The agent stopped reading messages.";
const NEVER_STARTED: &str = "The agent did not start.";
const CUT_BY_RESTART: &str = "Ktrlr restarted before the agent read this message.";

/// How long a send waits to say whether the agent took the message. Short, because a hub's other calls to the machine, Stop
/// among them, wait behind it. A message that fails later comes back as an item with `not_sent`.
const SEND_ANSWERS: Duration = Duration::from_secs(3);

/// Lets go of every agent's input, for the daemon's stop: the sends that wait on one end, and the next daemon writes to a
/// hosted agent alone. The other agents end with this daemon, and no notes hold what they did not take.
pub(crate) fn close_inputs(inner: &Inner, state: &mut State) {
    let mut lost = Vec::new();
    for (key, conversation) in &mut state.conversations.by_key {
        let Some(process) = &conversation.process else { continue };
        process.stdin.close();
        if process.host.is_none() && conversation.give_back(CUT_BY_RESTART, |_| true) {
            lost.push(key.clone());
        }
    }
    lost.iter().for_each(|key| unsent::keep(inner, state, key));
}

static GENERATION: AtomicU64 = AtomicU64::new(1);
static REQUESTS: AtomicU64 = AtomicU64::new(1);

/// The command an agent that takes its conversation over its protocol (codex's app-server, ACP) starts from: a code
/// session's agent with ktrlr's MCP wiring, or a chat's workspace command rendered fresh, since the conversation id
/// goes over the protocol, not the line.
fn protocol_command(inner: &Arc<Inner>, slot: &Slot, agent: &str) -> Result<String, RpcError> {
    protocol_line(inner, &slot.session, Some(&slot.agent), agent, &slot.command)
}

/// `protocol_command` for agent `row` of `session`, or for a command no row runs yet.
fn protocol_line(inner: &Arc<Inner>, session: &Session, row: Option<&AgentRecord>, agent: &str, command: &str) -> Result<String, RpcError> {
    match (session.kind, row) {
        (Kind::Chat, Some(row)) => Ok(crate::chats::agent_line(inner, session, row, row.conversation.as_deref().unwrap_or_default(), false)?.0),
        (Kind::Chat, None) => Ok(command.to_owned()),
        (Kind::Code, _) => Ok(agent_sessions::wired(inner, Some(&Identity::of(agent)), command)),
    }
}

/// The agent a call that names no program means: the agent of the session that was active last and is not closed, else the newest one, else the
/// agent a session with none starts (claude, or a chat's workspace default). Answers its row, command and identity.
pub(crate) fn default_agent(inner: &Arc<Inner>, session: &Session) -> Result<(Option<AgentRecord>, String, Option<Identity>), RpcError> {
    let rows = agent_rows::rows(&inner.state(), &session.id);
    if let Some(row) = agent_rows::last_active(&rows) {
        let (command, identity) = runs_of(inner, session, row);
        return Ok((Some(row.clone()), command, identity));
    }
    let command = match session.kind {
        Kind::Code => agent_sessions::DEFAULT_AGENT.to_owned(),
        Kind::Chat => crate::chats::default_command(inner, session)?,
    };
    let identity = identity_of(&command);
    Ok((None, command, identity))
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
    Agent::stored(Some(identity)).is_some_and(|agent| crate::agents::view_in_use(&lock(&inner.config).agents, &identity.driver, agent.as_str()) == AgentView::Conversation)
}

/// Whether agent `name` of the session runs in the conversation view: a process is up for its conversation. A stop ends
/// it and a daemon restart forgets it, while the view stays.
pub(crate) fn runs_in_view(inner: &Inner, session: &str, name: &str) -> bool {
    inner.state().conversations.by_key.get(&ConvKey::new(session, name)).is_some_and(|c| c.status != ConversationStatus::Stopped)
}

/// Starts agent `name`, which its row puts in the conversation view, now that its session is active, and sends `prompt` as its first message.
pub(crate) fn start_new(inner: &Arc<Inner>, session: &str, name: &str, prompt: Option<&str>) -> Result<(), RpcError> {
    let record = resolve(&inner.state(), session)?;
    let placed = slot(inner, &record, Some(name))?;
    crate::agent_trust::trust_for_claude(inner, placed.identity.as_ref(), std::path::Path::new(&record.path));
    let view = show(inner, session, Some(name))?;
    inner.state().hub.publish(Topic::Sessions, "conversation.changed", serde_json::to_value(view).expect("a view is JSON"));
    if let Some(text) = prompt.filter(|p| !p.trim().is_empty()) {
        send(inner, ConversationSendIn { session: session.to_owned(), terminal: Some(name.to_owned()), agent: None, text: text.to_owned(), attachments: Vec::new(), start: false, replaces: None })?;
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

pub(crate) use braking::{Unasked, brake, brake_why};

/// Whether codex, started as `command` in `cwd`, still asks the host. It reads files, so no caller holds the state lock.
fn codex_host_check(inner: &Inner, launch: &codex_host::HostLaunch) -> codex_host::HostCheck {
    let home = launch.home.as_ref().ok_or("codex's home is not checked yet")?.as_deref().map_err(Clone::clone)?;
    codex_host::check(&launch.command, &codex_host::Places { home: Some(home), cwd: &launch.cwd, system: &inner.options.codex_system_dir, ceiling: inner.options.codex_project_ceiling.as_deref() })
}

/// The launch of a codex process for the Editor brake: which home that process reads. Inside a wrapper the home is not the daemon's to
/// know. Otherwise it is asked of the shell that starts codex (`start_host_probe`), which runs the person's profile, so it waits until a
/// share needs it. Where the daemon was told codex's home (`DaemonOptions::codex_home`, which only tests set) that home counts.
fn codex_host_launch(inner: &Inner, identity: Option<&Identity>, command: String, session: &Session, agent_name: &str) -> codex_host::HostLaunch {
    let home = if identity.is_some_and(|identity| identity.wrapper.is_some()) {
        Some(Err("codex runs inside a wrapper, whose settings this check cannot read".to_owned()))
    } else if cfg!(windows) {
        // The probe is a POSIX shell line.
        Some(Err("this check does not read codex's home on Windows".to_owned()))
    } else if inner.options.codex_probe_shell.is_none() {
        inner.options.codex_home.clone().map(Ok)
    } else {
        None
    };
    codex_host::HostLaunch { command, cwd: PathBuf::from(&session.path), home, probing: false, session: session.clone(), agent_name: agent_name.to_owned() }
}

/// Asks the shell that starts codex where codex's home is, for conversation `key`, when a live share is of it and the question has not
/// been asked for this process. The shell runs the person's profile, so a conversation nobody shares never pays for it. It runs on its own
/// thread, off the state lock, and the verdict reads "not checked yet" until it answers. Safe to call again: it asks once per process.
pub(crate) fn start_host_probe(inner: &Arc<Inner>, key: &ConvKey) {
    let (launch, generation) = {
        let mut state = inner.state();
        if !state.shares.is_for(key) {
            return;
        }
        let Some(conversation) = state.conversations.by_key.get_mut(key) else { return };
        let Some(generation) = conversation.process.as_ref().map(|p| p.generation) else { return };
        let Some(launch) = conversation.host_launch.as_mut().filter(|l| l.home.is_none() && !l.probing) else { return };
        launch.probing = true;
        (launch.clone(), generation)
    };
    let (probing, key, failed) = (Arc::clone(inner), key.clone(), key.clone());
    let spawned = std::thread::Builder::new().name("codex-home-probe".into()).spawn(move || {
        let shell = probing.options.codex_probe_shell.as_ref().map_or_else(agent_sessions::login_shell, |shell| shell.to_string_lossy().into_owned());
        let argv = agent_sessions::command_argv(&shell, codex_host::HOME_PROBE);
        let home = probe_codex_home(&argv, &launch.cwd, |cmd| {
            cmd.envs(agent_env(&probing, &launch.session, Some(&launch.agent_name)));
            cmd.envs(crate::plugin_bindings::session_env(&probing, &launch.session));
        });
        {
            let mut state = probing.state();
            let Some(conversation) = state.conversations.by_key.get_mut(&key).filter(|c| c.process.as_ref().is_some_and(|p| p.generation == generation)) else { return };
            if let Some(launch) = conversation.host_launch.as_mut() {
                launch.home = Some(home);
                launch.probing = false;
            }
        }
        recheck_codex_host_of(&probing, &key, Some(generation));
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "cannot start the check of codex's home");
        if let Some(launch) = inner.state().conversations.by_key.get_mut(&failed).and_then(|c| c.host_launch.as_mut()) {
            launch.probing = false;
        }
    }
}

/// How long the shell that starts codex gets to say where codex's home is. A profile that waits for input must not stall the launch.
const HOME_PROBE_DEADLINE: Duration = Duration::from_secs(10);

/// How long the stdout reader gets to end after a timed-out probe's process group is killed.
const HOME_PROBE_READER_GRACE: Duration = Duration::from_secs(10);

/// Runs `argv` (a login shell running `codex_host::HOME_PROBE`) with the environment codex will get, in codex's folder.
fn probe_codex_home(argv: &[String], cwd: &Path, prepare: impl FnOnce(&mut Command)) -> Result<PathBuf, String> {
    probe_codex_home_within(argv, cwd, HOME_PROBE_DEADLINE, prepare).0
}

/// [`probe_codex_home`] with its deadline, and whether the stdout reader thread ended. The shell leads a process group of its own and a
/// timeout kills the group, and the shell itself in case it left the group (and off Unix, where there is no group to signal): a
/// process the profile left in the background can hold stdout open, and killing only the shell would leave the reader blocked for as
/// long as that process lives.
fn probe_codex_home_within(argv: &[String], cwd: &Path, deadline: Duration, prepare: impl FnOnce(&mut Command)) -> (Result<PathBuf, String>, bool) {
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).current_dir(cwd);
    prepare(&mut cmd);
    group::own_group(&mut cmd);
    let mut child = match spawn::spawn(&mut cmd) {
        Ok(child) => child,
        Err(e) => return (Err(format!("cannot ask the shell that starts codex where codex's home is: {e}")), true),
    };
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::Builder::new().name("codex-home-probe-read".into()).spawn(move || {
        let mut text = String::new();
        let _ = std::io::Read::read_to_string(&mut stdout, &mut text);
        let _ = tx.send(text);
    });
    if let Err(e) = reader {
        group::kill(child.id());
        let _ = child.kill();
        let _ = child.wait();
        return (Err(format!("cannot read what the shell that starts codex says: {e}")), true);
    }
    let Ok(output) = rx.recv_timeout(deadline) else {
        group::kill(child.id());
        let _ = child.kill();
        let _ = child.wait();
        let reader_ended = rx.recv_timeout(HOME_PROBE_READER_GRACE).is_ok();
        if !reader_ended {
            tracing::warn!("the check of codex's home left a process that holds its output open");
        }
        return (Err("the shell that starts codex did not say where codex's home is in time".to_owned()), reader_ended);
    };
    let _ = child.wait();
    (codex_host::home_from_probe(&output), true)
}

/// Checks the host's codex settings again for the process of `generation`, when a turn begins: a settings file can change between turns.
fn recheck_codex_host(inner: &Arc<Inner>, key: &ConvKey, generation: u64) {
    recheck_codex_host_of(inner, key, Some(generation));
}

/// Checks the host's codex settings again for whatever process conversation `key` runs now. The share-role worker calls it right before it
/// decides an Editor's message, so a settings change since the last turn start counts. A conversation with no codex launch is left alone.
pub(crate) fn refresh_codex_host(inner: &Arc<Inner>, key: &ConvKey) {
    start_host_probe(inner, key);
    recheck_codex_host_of(inner, key, None);
}

fn recheck_codex_host_of(inner: &Arc<Inner>, key: &ConvKey, generation: Option<u64>) {
    let (launch, generation) = {
        let state = inner.state();
        let process = state.conversations.by_key.get(key).and_then(|c| c.process.as_ref().map(|p| p.generation));
        let live = state.conversations.by_key.get(key).filter(|_| process.is_some() && generation.is_none_or(|g| process == Some(g)));
        (live.and_then(|c| c.host_launch.clone()), process.unwrap_or_default())
    };
    let Some(launch) = launch else { return };
    let verdict = codex_host_check(inner, &launch);
    let mut state = inner.state();
    let Some(conversation) = state.conversations.by_key.get_mut(key).filter(|c| c.process.as_ref().is_some_and(|p| p.generation == generation)) else { return };
    if conversation.host_check.as_ref() != Some(&verdict) {
        conversation.host_check = Some(verdict);
        publish_changed(&mut state, key);
    }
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

/// The status a share's guests see. They cannot answer the host's question, so one that no turn waits for is none of theirs.
fn share_status(status: ConversationStatus, turn_started_at: Option<u64>) -> ConversationStatus {
    if status == ConversationStatus::Blocked && turn_started_at.is_none() { ConversationStatus::Idle } else { status }
}

/// The items and status of the conversation `key` as a guest of a share is first shown them; none for a conversation that is gone.
pub(crate) fn items_and_status(state: &State, key: &ConvKey) -> Option<(Vec<Item>, ConversationStatus)> {
    let view = view_of(state, key, agent_word(state, key), true).ok()?;
    Some((for_guests(state, key, view.items), share_status(view.status, view.turn_started_at)))
}

fn held_from_guests(state: &State, key: &ConvKey, id: &str) -> bool {
    state.conversations.by_key.get(key).is_some_and(|c| c.held_from_guests.iter().any(|held| held == id))
}

/// `items` without the ones a share's guests do not get yet (`Conversation::held_from_guests`).
fn for_guests(state: &State, key: &ConvKey, mut items: Vec<Item>) -> Vec<Item> {
    items.retain(|item| !held_from_guests(state, key, &item.id));
    items
}

/// Where the bytes of the images `items` name are, to hand to a share's guests. Looks nothing up on disk.
pub(crate) fn image_sources(state: &State, key: &ConvKey, items: &[Item]) -> crate::share::ImageSources {
    let Some(conversation) = state.conversations.by_key.get(key) else { return Default::default() };
    items.iter().flat_map(|item| &item.images).filter_map(|image| Some((image.id.clone(), conversation.transcript.images.source(&image.id)?))).collect()
}

/// The conversation `key` as clients see it, from the stored session and the agent's row as they are now.
fn view_of(state: &State, key: &ConvKey, agent: &str, with_items: bool) -> Result<ConversationView, RpcError> {
    let session = state.sessions.get(&key.session).map_err(crate::errors::store_error)?;
    let row = agent_rows::row(state, &key.session, &key.agent)?;
    Ok(view_with(state, key, &session, &row, agent, with_items))
}

fn view_with(state: &State, key: &ConvKey, session: &Session, row: &AgentRecord, agent: &str, with_items: bool) -> ConversationView {
    let conversation = state.conversations.by_key.get(key);
    let replay = conversation.filter(|c| c.replaying).map(replay_view);
    let settings = settings_of(row);
    let status = replay.as_ref().map(|v| v.status).or_else(|| conversation.map(|c| c.status)).unwrap_or_default();
    let activity = replay.as_ref().map_or_else(|| conversation.and_then(|c| c.activity.clone()), |v| v.activity.clone());
    let mut items = match (with_items, replay, conversation) {
        (false, _, _) => Vec::new(),
        (true, Some(view), _) => view.items,
        (true, None, Some(c)) => c.items(),
        (true, None, None) => Vec::new(),
    };
    for item in &mut items {
        name_sender(state, key, item);
    }
    ConversationView {
        session: session.id.clone(),
        machine: session.machine.clone(),
        terminal: Some(key.agent.clone()),
        agent_name: Some(key.agent.clone()),
        view: agent_rows::view_of(row),
        status,
        agent: agent.to_owned(),
        agent_session_id: row.conversation.clone(),
        first_prompt: conversation.and_then(|c| first_prompt(state, key, &c.transcript.items)),
        last_used_ms: conversation.and_then(|c| c.transcript.items.iter().filter_map(|i| i.ended_at.or(i.started_at)).max()),
        items,
        error: conversation.and_then(|c| c.error.clone()),
        turn_started_at: conversation.and_then(|c| c.turn_started_at),
        activity,
        mode: settings.mode.map(str::to_owned),
        modes: conversation.and_then(|c| c.agent.map(|a| mode_list(c, a))).unwrap_or_default().into_iter().map(|m| m.value).collect(),
        mode_info: conversation.and_then(|c| c.agent.map(|a| mode_list(c, a))).unwrap_or_default(),
        model: settings.model.map(str::to_owned).or_else(|| conversation.and_then(|c| c.seen_model.clone())),
        effort: settings.effort.map(str::to_owned).or_else(|| conversation.and_then(|c| c.seen_effort.clone())),
        models: conversation.map(|c| c.models.clone()).unwrap_or_default(),
        context: conversation.and_then(|c| ContextUse::of(c.context_used?, c.context_window?)),
        commands: conversation.map(|c| with_terminal_commands(c.commands.clone(), c.agent)).unwrap_or_default(),
        queue: queue::waiting(state, key),
        shell_waiting: conversation.map_or(0, Conversation::shell_waiting),
        steer: conversation.and_then(|c| c.driver.as_ref()).map(|d| d.steer()),
        turns: conversation.map(|c| c.turns.done.clone()).unwrap_or_default(),
        extension_statuses: conversation.map(Conversation::shown_statuses).unwrap_or_default(),
        extension_widgets: conversation.map(|c| extension_texts(&c.widgets)).unwrap_or_default(),
    }
}

fn extension_texts(by_key: &BTreeMap<String, String>) -> Vec<ExtensionText> {
    by_key.iter().map(|(key, text)| ExtensionText { key: key.clone(), text: text.clone() }).collect()
}

/// What a view of a replaying conversation shows. A request the replay has not seen answered is not open yet: its turn reads
/// as working and its call as running until `caught_up` publishes the replayed state (t-civhgm12).
struct ReplayView {
    status: ConversationStatus,
    activity: Option<String>,
    items: Vec<Item>,
}

fn replay_view(conversation: &Conversation) -> ReplayView {
    let mut items = conversation.items();
    for tool in items.iter_mut().filter_map(|item| item.tool.as_mut()) {
        if tool.request.take().is_some() && tool.status == ToolStatus::Asking {
            tool.status = ToolStatus::Running;
        }
    }
    let status = match conversation.status {
        ConversationStatus::Blocked => conversation.unblocked(),
        other => other,
    };
    ReplayView { status, activity: conversation.live_words(status, &items), items }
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
    let Ok(view) = view_of(state, key, agent_word(state, key), false) else { return };
    let status = share_status(view.status, view.turn_started_at);
    let mut data = serde_json::to_value(view).expect("a view is JSON");
    let fields = data.as_object_mut().expect("a view is an object");
    fields.remove("items");
    fields.remove("turns");
    state.hub.publish(Topic::Sessions, "conversation.changed", data);
    state.shares.status(key, status);
    if state.shares.is_for(key) {
        let holds = brake_why(state, key);
        crate::share::brake_moved(state, key, holds);
    }
    publish(state, &session, "session.updated");
    crate::agent_alerts::view_agent_moved(state, &key.session, &key.agent);
}

/// The whole conversation with its items, after the agent's record replaced them or a call went in before others: a client replaces what it
/// holds.
fn publish_restarted(state: &mut State, key: &ConvKey) {
    if let Some(conversation) = state.conversations.by_key.get_mut(key) {
        conversation.unplaced.clear();
    }
    let Ok(view) = view_of(state, key, agent_word(state, key), true) else { return };
    let shared = for_guests(state, key, view.items.clone());
    let sources = image_sources(state, key, &shared);
    let run = answer::run_of(state, key);
    state.shares.note_run(key, run.as_deref());
    state.shares.restarted(key, &shared, share_status(view.status, view.turn_started_at), &sources);
    let bytes = serde_json::to_vec(&view).map_or(0, |line| line.len());
    let pause = list_pause(bytes, state.shares.is_for(key));
    if let Some(conversation) = state.conversations.by_key.get_mut(key) {
        conversation.list_after = Some(Instant::now() + pause);
    }
    state.hub.publish(Topic::Sessions, "conversation.changed", serde_json::to_value(view).expect("a view is JSON"));
}

/// `item` as clients and guests see it: a guest's message that this daemon sent names the guest and holds the guest's words alone
/// (`share::sender_of`). The transcript keeps the exact text the agent got, which matching a sent message to its row and a send again need.
fn name_sender(state: &State, key: &ConvKey, item: &mut Item) {
    if item.kind != ItemKind::User || item.from.is_some() {
        return;
    }
    if let Some((from, words)) = crate::share::sender_of(state, &key.session, &item.id, &item.text) {
        item.text = words;
        item.from = Some(from);
    }
}

fn publish_item(state: &mut State, key: &ConvKey, item: &Item) {
    if state.conversations.by_key.get(key).is_some_and(|conversation| conversation.unplaced.contains(&item.id)) {
        return;
    }
    let mut item = item.clone();
    name_sender(state, key, &mut item);
    let item = &item;
    if !held_from_guests(state, key, &item.id) {
        let sources = image_sources(state, key, std::slice::from_ref(item));
        let run = answer::run_of(state, key);
        state.shares.note_run(key, run.as_deref());
        state.shares.item(key, item, &sources);
    }
    let data = json!({ "session": key.session, "machine": sessions::LOCAL_MACHINE, "agent_name": key.agent, "terminal": key.agent, "item": item });
    state.hub.publish(Topic::Sessions, "conversation.item", data);
}

/// Reads the conversation's earlier turns into the session's conversation, once, and starts its agent: claude's turns come from
/// its transcript file, codex's with `thread/resume`, so with a thread to resume the view fails when the process does not start.
fn load(inner: &Arc<Inner>, slot: &Slot, agent: Agent) -> Result<(), RpcError> {
    let (key, session) = (&slot.key, &slot.session);
    if inner.state().conversations.by_key.get(key).is_some_and(|c| c.loaded) {
        return Ok(());
    }
    unsent::bring_back(inner, key, agent);
    keep_as_sent(inner, slot, agent);
    turn_changes::bring_back(inner, key, agent);
    if agent.adapter().history_from_process() {
        entry(&mut inner.state(), key, agent).loaded = true;
        if slot.conversation().is_some_and(|id| has_transcript(inner, session, agent, id)) {
            ensure_process(inner, slot)?;
            return Ok(());
        }
    } else {
        read_history(inner, slot, agent);
        let mut state = inner.state();
        let conversation = entry(&mut state, key, agent);
        if conversation.loaded {
            return Ok(());
        }
        conversation.loaded = true;
    }
    // The agents list their models only over their own protocol, so the process starts with the view: the composer's
    // model chip works before the first message (Hayden, t-hc0fz5hb). It waits idle until a send.
    if let Err(e) = ensure_process(inner, slot) {
        note_failed_start(&mut inner.state(), key, e);
    }
    Ok(())
}

/// Takes the messages that the agent has in its own record out of the unsent ones. An agent that ends right after it read a message can
/// have kept it without a word about it, so the daemon gave it back: the conversation would show it twice, and the agent would get it again.
fn keep_as_sent(inner: &Arc<Inner>, slot: &Slot, agent: Agent) {
    let has_unsent = |inner: &Inner| inner.state().conversations.by_key.get(&slot.key).is_some_and(|c| !c.not_sent.is_empty());
    if !has_unsent(inner) {
        return;
    }
    let record = match agent.adapter().read_file_history(inner, slot) {
        Ok(record) => record,
        Err(e) => return tracing::warn!(conversation = %slot.key.address(), "cannot tell whether the agent has the messages that were not sent: {e}"),
    };
    let mut state = inner.state();
    let Some(conversation) = state.conversations.by_key.get_mut(&slot.key) else { return };
    let sent = conversation.take_recorded(&record);
    if sent.is_empty() {
        return;
    }
    // Any other view gets the row with the history it still has to read.
    if conversation.history_read && !agent.adapter().history_from_process() {
        conversation.transcript.put_last(sent);
    }
    unsent::keep(inner, &state, &slot.key);
    publish_restarted(&mut state, &slot.key);
    publish_changed(&mut state, &slot.key);
}

/// As `keep_as_sent`, for an agent that goes to its terminal: from there its record goes on, and no longer ends with the message. The old
/// process can take a moment to write it.
fn keep_as_sent_soon(inner: &Arc<Inner>, slot: Slot, agent: Agent) {
    let watcher = Arc::clone(inner);
    let spawned = std::thread::Builder::new().name("conversation-record".into()).spawn(move || {
        for wait in [100, 400, 1500] {
            std::thread::sleep(Duration::from_millis(wait));
            keep_as_sent(&watcher, &slot, agent);
        }
    });
    if let Err(e) = spawned {
        tracing::warn!("cannot look for the messages that were not sent in the agent's record: {e}");
    }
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
    if host::wait_for_ends(inner, &slot.key).is_err() {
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
    images::check_files(&mut transcript.items);
    let mut state = inner.state();
    crate::share::answers::mark_answered(&state, &slot.key, &mut transcript.items);
    let conversation = entry(&mut state, &slot.key, agent);
    if !conversation.history_read {
        // The history has no run that still waits for its message: its row goes after the history.
        let waiting: Vec<Item> = conversation.pending_shell.iter().filter_map(|run| conversation.transcript.get(&run.row).cloned()).collect();
        conversation.transcript = transcript;
        for row in waiting {
            conversation.transcript.entry(&row.id, || row.clone());
        }
        conversation.mark_subagents(conversation.calls_with_subagents());
        conversation.transcript.keep_images(&conversation.not_sent);
        conversation.history_read = true;
    }
    drop(state);
    watch_background_runs(inner, &slot.key);
}

/// The variables of every process the Conversation View starts for an agent (its turns, history reads and summaries):
/// the session it acts for, `KTRLR_VIEW=conversation` and the agent's name in `KTRLR_AGENT`. A process that is no agent of the
/// session (a probe that lists what an agent program offers) names none.
fn agent_env(inner: &Inner, session: &Session, agent: Option<&str>) -> Vec<(&'static str, String)> {
    let mut env = vec![(agent_sessions::VIEW_ENV, "conversation".to_owned())];
    // A list for a repository with no session (`history::place`) acts for none.
    if !session.id.is_empty() {
        env.push(("KTRLR_SESSION", format!("{}/{}", inner.machines.machine_id, session.id)));
    }
    env.extend(agent.map(|name| (agent_sessions::AGENT_ENV, name.to_owned())));
    env
}

/// The session's codex thread as codex itself answers it, from a `codex app-server` that lives for this one read: the
/// same command, flags and login as the session's agent, with no turn and no model call. It pages `thread/turns/list`,
/// and asks `thread/read` for the whole thread when codex has no such method. A session with no thread on disk yet
/// has no history.
fn codex_history(inner: &Arc<Inner>, slot: &Slot) -> Result<Transcript, String> {
    let session = &slot.session;
    let mut transcript = Transcript::default();
    let Some(thread) = slot.conversation().filter(|id| has_transcript(inner, session, Agent::Codex, id)) else { return Ok(transcript) };
    let command = Agent::Codex.adapter().with_settings(&protocol_command(inner, slot, Agent::Codex.as_str()).map_err(|e| e.message)?, &settings_of(&slot.agent), true);
    let line = crate::agent_wrappers::launch(inner, slot.identity.as_ref(), Path::new(&session.path), &codex::line(&command), crate::agent_wrappers::Io::Pipes).map_err(|e| e.message)?;
    let argv = agent_sessions::command_argv(&agent_sessions::login_shell(), &line);
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]).current_dir(&session.path).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    cmd.envs(agent_env(inner, session, Some(slot.agent_name())));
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
    let mut call = OneShot { name: "codex", stdin, replies: rx, next: 0, deadline: Instant::now() + inner.options.agent_patience.history };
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

pub(crate) fn show(inner: &Arc<Inner>, reference: &str, agent: Option<&str>) -> Result<ConversationView, RpcError> {
    let session = resolve(&inner.state(), reference)?;
    let slot = match slot(inner, &session, agent) {
        Ok(slot) => slot,
        // A session started with no agent shows an empty conversation in the terminal view, as it did.
        Err(e) if e.kind() == ErrorKind::NotFound && agent.is_none() => return Ok(ConversationView { session: session.id.clone(), machine: session.machine.clone(), ..ConversationView::default() }),
        Err(e) => return Err(e),
    };
    let found = slot.agent();
    if let Some(found) = found.filter(|_| slot.view() == AgentView::Conversation) {
        // A stopped session's agent starts with the session, not with a look at it: the view shows its history.
        if session.state == SessionState::Active {
            load(inner, &slot, found)?;
        } else if !found.adapter().history_from_process() {
            read_history(inner, &slot, found);
        }
    }
    view_of(&inner.state(), &slot.key, found.map_or("", Agent::as_str), true)
}

/// Starts the agents of a started session that run in the conversation view, each resuming its own conversation, as a start does for an
/// agent in its terminal.
pub(crate) fn resume(inner: &Arc<Inner>, session: &Session) {
    let rows = agent_rows::rows(&inner.state(), &session.id);
    for row in rows.iter().filter(|row| row.state == AgentState::Running && agent_rows::in_conversation(row)) {
        match show(inner, &session.id, Some(&row.name)) {
            Ok(view) => inner.state().hub.publish(Topic::Sessions, "conversation.changed", serde_json::to_value(view).expect("a view is JSON")),
            Err(e) => tracing::warn!(session = %session.id, agent = %row.name, "cannot resume the conversation: {}", e.message),
        }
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
    let key = ConvKey::new(&record.id, name);
    let command = terminal.labels.get(AGENT_COMMAND_LABEL).cloned().unwrap_or_else(|| terminal_program(name));
    let identity = terminal_identity(terminal);
    let agent = Agent::stored(identity.as_ref())?;
    let file = agent.adapter().store(inner).and_then(|store| store.file(&record.path, &id));
    let last_used_ms = file.as_ref().and_then(|f| std::fs::metadata(f).ok()?.modified().ok()).and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64);
    if file.is_some() && !prompts.contains_key(&id) {
        let held = AgentRecord { conversation: Some(id.clone()), ..agent_rows::new_row(&record.id, name, &command, identity.as_ref(), AgentView::Terminal) };
        let source = Slot { session: record.clone(), agent: held, key, command, identity };
        match agent.adapter().read_file_history(inner, &source) {
            Ok(history) => {
                if let Some(first) = first_prompt(&inner.state(), &source.key, &history.items) {
                    prompts.insert(id.clone(), first);
                }
            }
            Err(e) => tracing::debug!(session = %record.id, terminal = %name, "cannot read the conversation for its tab: {e}"),
        }
    }
    Some(sessions::view::ConversationAbout { first_prompt: prompts.get(&id).cloned(), id, last_used_ms })
}

const FIRST_PROMPT_CHARS: usize = 120;

/// The person's first message, on one line and cut to `FIRST_PROMPT_CHARS`: a guest's words alone when a guest sent it (`name_sender`).
fn first_prompt(state: &State, key: &ConvKey, items: &[Item]) -> Option<String> {
    let mut first = items.iter().find(|i| i.kind == ItemKind::User && !i.text.trim().is_empty())?.clone();
    name_sender(state, key, &mut first);
    let text = first.text.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(match text.char_indices().nth(FIRST_PROMPT_CHARS) {
        Some((cut, _)) => format!("{}…", text[..cut].trim_end()),
        None => text,
    })
}

/// Whether `status` is one of a turn, or of a question that needs an answer or a Stop. `Conversation::turn_runs` tells the two apart. A starting process has no turn: the view starts one
/// idle, and a send moves it to working at once.
fn in_turn(status: ConversationStatus) -> bool {
    matches!(status, ConversationStatus::Working | ConversationStatus::Blocked)
}

/// The refusal of a call that needs to know what the agent does now, while a replay has only shown what it did earlier.
fn replay_conflict(conversation: &Conversation, session: &str, again: &str) -> Result<(), RpcError> {
    if !conversation.replaying {
        return Ok(());
    }
    Err(RpcError::new(ErrorKind::Conflict, format!("session {session} is still catching up with its agent: {again} in a moment")))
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
    let slot = slot(inner, &session, input.terminal.as_deref())?;
    let Some(agent) = slot.agent() else {
        return Err(RpcError::new(ErrorKind::Invalid, format!("agent {} of session {} runs {}, which has no conversation view", slot.agent_name(), session.id, slot.program()))
            .hint(format!("Ktrlr has one for {VIEW_AGENTS}")));
    };
    let name = slot.key.agent.clone();
    let since = since(inner, &session.id, &name);
    if slot.view() == input.view {
        return show(inner, &session.id, Some(&name));
    }
    match input.view {
        AgentView::Conversation => {
            let starting = hold_launch(inner, &session.id, &name, since)?;
            let slot = self::slot(inner, &session, Some(&name))?;
            if slot.view() == input.view {
                drop(starting);
                return show(inner, &session.id, Some(&name));
            }
            to_conversation(inner, slot, agent, input.force, starting)?;
        }
        AgentView::Terminal => {
            let starting = hold_launch(inner, &session.id, &name, since)?;
            let slot = self::slot(inner, &session, Some(&name))?;
            if slot.view() == input.view {
                drop(starting);
                return show(inner, &session.id, Some(&name));
            }
            let key = slot.key.clone();
            let terminal = match to_terminal(inner, slot, agent, input.force, &starting) {
                Ok(terminal) => terminal,
                Err(e) => {
                    drop(starting);
                    go_on_with_queue(inner, &session, &key);
                    return Err(e);
                }
            };
            let address = crate::agent_launches::finish(inner, starting, terminal)?;
            show_terminals(inner, &session, &key)?;
            if let Some(text) = input.send.filter(|text| !text.trim().is_empty()) {
                send_when_ready(inner, address, text, |_| {});
            }
        }
    }
    show(inner, &session.id, Some(&name))
}

/// Starts agent `key` again after a switch that ended its process and then failed, when prompts wait in the queue: only a running agent
/// takes them.
fn go_on_with_queue(inner: &Arc<Inner>, session: &Session, key: &ConvKey) {
    let Ok(slot) = slot(inner, session, Some(&key.agent)) else { return };
    if slot.view() != AgentView::Conversation || !queue::goes_on(&inner.state(), key) {
        return;
    }
    let started = ensure_process(inner, &slot);
    end_unless_ready(inner, key);
    let mut state = inner.state();
    if let Err(e) = started {
        note_failed_start(&mut state, key, e);
    }
    publish_changed(&mut state, key);
}

/// What core says when it refused a send before it typed anything, so that a second try cannot send the text twice.
const CORE_TYPED_NOTHING: &str = "nothing was typed";
const READY_POLL: Duration = Duration::from_millis(250);

/// What became of a message that ktrlr was to type in an agent terminal once it is ready.
enum Typed {
    Sent,
    /// The daemon stops first, which leaves the message to the next one.
    Stopping,
    /// It did not go, for the reason the person reads. Not typed again: with no answer from core it may be there already.
    Lost(String),
}

const TERMINAL_ENDED: &str = "The agent's terminal ended before it got this message.";

/// Sends `text` to the agent terminal at `address` once its program reports idle, in the background: the switch answers
/// at once, and the TUI takes a few seconds to draw its prompt. `then` gets what became of it.
fn send_when_ready(inner: &Arc<Inner>, address: String, text: String, then: impl FnOnce(Typed) + Send + 'static) {
    let inner = inner.clone();
    std::thread::spawn(move || then(send_once_idle(&inner, &address, &text)));
}

fn send_once_idle(inner: &Inner, address: &str, text: &str) -> Typed {
    let deadline = Instant::now() + inner.options.agent_patience.terminal_ready;
    while Instant::now() < deadline {
        if inner.stopping.load(Ordering::SeqCst) {
            return Typed::Stopping;
        }
        match inner.terminals.get(address) {
            Ok(t) if let Some(shell) = crate::terminals::shell_in_front(&t) => {
                return Typed::Lost(format!("The agent no longer runs in its terminal, which shows a {shell} prompt, so Ktrlr typed nothing."));
            }
            Ok(t) if t.status.as_ref().is_some_and(|s| s.state == "idle") => {
                match inner.terminals.send(address, text, &core_client::types::SendOptions::default()) {
                    // An agent can report idle while its screen still draws, or show a dialog right after. Core types nothing then.
                    Err(e) if e.kind() == ErrorKind::Conflict || e.message.contains(CORE_TYPED_NOTHING) => {
                        tracing::debug!(terminal = %address, "the agent terminal takes no message yet: {}", e.message);
                    }
                    Err(e) => {
                        tracing::warn!(terminal = %address, "cannot send the first message to the agent terminal: {}", e.message);
                        return Typed::Lost(match e.kind() {
                            ErrorKind::NotFound => TERMINAL_ENDED.to_owned(),
                            // No answer, or the link to core broke: core may have typed it.
                            ErrorKind::Unavailable => "Core did not answer, so this message may be in its terminal already. Look there before you send it.".to_owned(),
                            _ => format!("Core would not type this message ({}).", e.message),
                        });
                    }
                    Ok(_) => return Typed::Sent,
                }
            }
            Ok(t) if !t.is_live() => return Typed::Lost(TERMINAL_ENDED.to_owned()),
            Err(e) if e.kind() == ErrorKind::NotFound => return Typed::Lost(TERMINAL_ENDED.to_owned()),
            _ => {}
        }
        // A poll, not a watch: a watch's next change may never come, and this thread must end at the deadline.
        std::thread::sleep(READY_POLL);
    }
    tracing::warn!(terminal = %address, "the agent terminal did not get ready to take its first message");
    Typed::Lost("The agent's terminal was not ready for this message in time.".to_owned())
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
    agent.adapter().store(inner)?.newest(&session.path, since, &held_by_others(inner, &slot.key))
}

/// The conversation that shows the agent in `terminal` may have left the one it holds, `held`: its program wrote another one in the
/// folder later, which no agent holds. codex's `/new` and `/resume` in a terminal go unreported, so the row stays on the old one
/// (t-pdzt8a2f). It may also be a codex the person runs outside ktrlr, so this is a reason to ask, not an answer. None for a terminal
/// whose session hooks report each move (claude, pi): its own line says so, as one from before ktrlr had the hooks runs without.
fn later_conversation(inner: &Arc<Inner>, slot: &Slot, agent: Agent, terminal: &Terminal, held: &str) -> Option<String> {
    let registry = inner.agent_drivers.registry();
    let driver = slot.identity.as_ref().and_then(|identity| registry.get(&identity.driver));
    let hooks = driver.and_then(|driver| crate::agent_wiring::session_hooks_dir(&crate::agent_wiring::dir(&inner.options.paths.data_home), driver));
    if hooks.is_some_and(|hooks| terminal.argv.iter().any(|word| word.contains(&*hooks.to_string_lossy()))) {
        return None;
    }
    let since = terminal_started(terminal).unwrap_or_else(|| created(&slot.session));
    agent.adapter().store(inner)?.newest(&slot.session.path, since, &held_by_others(inner, &slot.key)).filter(|newest| newest != held)
}

/// The conversation the agent of `key` holds and how long its own record of it is now: what a dropped skip row notes (`skip_left`).
pub(crate) fn record_len(inner: &Inner, state: &State, key: &ConvKey) -> Option<(String, u64)> {
    let agent = state.conversations.by_key.get(key)?.agent?;
    let id = state.sessions.agent(&key.session, &key.agent).ok()?.conversation?;
    let path = state.sessions.get(&key.session).ok()?.path;
    let file = agent.adapter().store(inner)?.file(&path, &id)?;
    Some((id, std::fs::metadata(file).ok()?.len()))
}

fn to_conversation(inner: &Arc<Inner>, slot: Slot, agent: Agent, force: bool, starting: Starting) -> Result<(), RpcError> {
    let Slot { key, session, agent: row, command, identity } = &slot;
    if !force && agent_terminal_working(&inner.state(), session, key) {
        return Err(RpcError::new(ErrorKind::Conflict, format!("the agent of session {} is working", session.id)).hint("wait for its turn to end, or pass force to cut it off"));
    }
    let live = agent_sessions::live_terminals(inner, session);
    let terminal = slot_terminal(&live, key);
    let launched = terminal.and_then(|t| t.labels.get(AGENT_SESSION_LABEL)).cloned();
    let known = row.conversation.clone().or(launched).filter(|id| !agent.adapter().names_own_thread() || has_transcript(inner, session, agent, id));
    let id = known.or_else(|| guess_id(inner, &slot, agent, terminal));
    let known_models = inner.state().conversations.by_key.get(key).map(|c| c.models.clone()).unwrap_or_default();
    let history = id.as_deref().map(|id| history_of(inner, session, agent, id, &known_models)).unwrap_or_default();
    // While a share owes the agent its earlier mode, the agent's own record may still say the skip mode: the row holds the earlier one. After
    // the row goes, the record keeps naming the skip mode until the agent writes again, so it counts only when written since.
    let left = inner.state().sessions.skip_left(&key.session, &key.agent).ok().flatten();
    // Only a mode line written after the drop is a pick: the record only grows, and the line claude wrote while in Skip stays its last one
    // until claude writes the mode again, whatever else it appends. A record that gives no place for its mode (codex's) is read as it is.
    let mode_end = history.mode_end;
    let stale = |mode: &str| left.as_ref().is_some_and(|left| left.skip_mode == mode && id.as_deref() == Some(left.conversation.as_str()) && mode_end.is_some_and(|end| end <= left.record_len));
    let history_mode = history.mode.filter(|_| !crate::share::skip::has_row(&inner.state(), key)).filter(|mode| !stale(mode));
    let mode = history_mode.or_else(|| row.mode.clone()).or_else(|| agent.adapter().command_mode(command));
    let (command_model, command_effort) = agent.adapter().command_choice(command);
    let model = history.model.or_else(|| row.model.clone()).or(command_model);
    let effort = history.effort.or_else(|| row.effort.clone()).or(command_effort);
    if starting.ended() {
        return Err(crate::agent_launches::ended_meanwhile());
    }
    let in_row = on_record::Values { mode: mode.clone(), model: model.clone(), effort: effort.clone() };
    let used = on_record::take(inner, key, id.as_deref(), &in_row);
    // The record changes first: the agent terminal's end must not close an agent that moved to the conversation view.
    agent_rows::change(inner, &key.session, &key.agent, |agent_row| {
        agent_row.view = AgentView::Conversation.as_str().to_owned();
        if agent_row.identity.is_none() {
            agent_row.identity.clone_from(identity);
        }
        for (field, value) in [(&mut agent_row.mode, &mode), (&mut agent_row.model, &model), (&mut agent_row.effort, &effort)] {
            if value.is_some() {
                field.clone_from(value);
            }
        }
        // A setting on record was used, so the one the terminal left wins. The empty row asks for nothing, also when a restart comes before
        // the agent's session opens.
        for (field, used) in [(&mut agent_row.mode, &used.mode), (&mut agent_row.model, &used.model), (&mut agent_row.effort, &used.effort)] {
            field.take_if(|value| used.as_ref() == Some(value));
        }
        if id.is_some() {
            agent_row.conversation.clone_from(&id);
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
    if starting.ended() {
        return Err(crate::agent_launches::ended_meanwhile());
    }
    let record = resolve(&inner.state(), &key.session)?;
    let slot = self::slot(inner, &record, Some(&key.agent))?;
    let mut state = inner.state();
    let conversation = entry(&mut state, &slot.key, agent);
    conversation.loaded = false;
    conversation.history_read = false;
    conversation.error = None;
    conversation.status = ConversationStatus::Stopped;
    drop(state);
    // The load can start the agent, which takes the hold itself.
    starting.finish().map_err(|_ended| crate::agent_launches::ended_meanwhile())?;
    load(inner, &slot, agent)?;
    let mut state = inner.state();
    publish_changed(&mut state, &slot.key);
    Ok(())
}

/// Answers the agent terminal it started, which the caller then finishes (`agent_launches::finish`): between the end of its
/// process and core's answer the agent has nothing that whatever ends it could find. An agent whose terminal does not start stays in the
/// view it was in, and that view says why.
fn to_terminal(inner: &Arc<Inner>, slot: Slot, agent: Agent, force: bool, starting: &Starting) -> Result<Launched, RpcError> {
    let was_in = slot.view();
    let Slot { key, session, agent: row, command, identity } = slot;
    // The caller read the session before it had the start, and the session may have ended since.
    let current = resolve(&inner.state(), &session.id)?;
    if current.state != SessionState::Active {
        return Err(agent_sessions::wrong_state(&current));
    }
    let gave_back;
    {
        let mut state = if force { state_once_read(inner, |ending| *ending == key) } else { inner.state() };
        let conversation = entry(&mut state, &key, agent);
        if !force && conversation.turn_runs() {
            return Err(RpcError::new(ErrorKind::Conflict, format!("the agent of session {} is working", session.id)).hint("wait for its turn to end, interrupt it, or pass force"));
        }
        if !force {
            stop_hook_conflict(conversation, &session.id, "the terminal view", "switch after the hook answers, or pass force to end it")?;
        }
        let process = conversation.take_process();
        conversation.status = ConversationStatus::Stopped;
        conversation.asking.clear();
        conversation.end_turn();
        gave_back = conversation.give_back(ENDED_UNREAD, |_| true);
        conversation.unread.clear();
        unsent::keep(inner, &state, &key);
        turn_changes::settle(inner, &mut state, &key);
        // Its question ended with the process, also when the terminal then cannot start.
        crate::agent_alerts::view_agent_moved(&mut state, &key.session, &key.agent);
        drop(state);
        stop_process(process);
    }
    let row = agent_rows::change(inner, &key.session, &key.agent, |agent_row| agent_row.view = AgentView::Terminal.as_str().to_owned()).unwrap_or(row);
    let slot = Slot { key: key.clone(), session, agent: row, command, identity };
    let started = launch_terminal(inner, &slot, agent, starting);
    if gave_back {
        keep_as_sent_soon(inner, slot, agent);
    }
    match &started {
        Ok(_) => entry(&mut inner.state(), &key, agent).error = None,
        Err(_) if starting.ended() => return Err(crate::agent_launches::ended_meanwhile()),
        Err(e) if was_in == AgentView::Conversation => {
            agent_rows::change(inner, &key.session, &key.agent, |agent_row| agent_row.view = was_in.as_str().to_owned())?;
            let mut state = inner.state();
            entry(&mut state, &key, agent).error = Some(format!("cannot open the agent's terminal: {}", e.message));
            publish_changed(&mut state, &key);
        }
        Err(_) => {}
    }
    started
}

/// Has core start the terminal of an agent whose row is in the terminal view already.
fn launch_terminal(inner: &Arc<Inner>, slot: &Slot, agent: Agent, starting: &Starting) -> Result<Launched, RpcError> {
    let Slot { key, session, agent: row, command, identity } = slot;
    host::wait_for_ends(inner, key)?;
    // The stored record, not the published view: the view qualifies `workspace` with its machine, and a chat's command lookup takes the bare key.
    let record = resolve(&inner.state(), &session.id)?;
    let settings = settings_of(&row);
    // A chat's agents take their tools from the workspace; a session's take ktrl's wiring at each start.
    let own = if session.kind == Kind::Code { agent_sessions::wired(inner, identity.as_ref(), &command) } else { command.clone() };
    let line = match (&row.conversation, session.kind) {
        (Some(id), Kind::Code) if has_transcript(inner, &session, agent, id) => {
            let command = agent.adapter().with_settings(&own, &settings, false);
            agent.adapter().terminal_line(&command, id)
        }
        // An agent that has not written its conversation yet starts it under the id it holds.
        (Some(id), Kind::Code) => {
            let command = agent.adapter().with_settings(&own, &settings, false);
            agent.adapter().fresh_line(&command, id).unwrap_or(command)
        }
        // codex names its own thread, so a chat's id is codex's only once codex wrote that thread.
        (Some(id), Kind::Chat) if agent.adapter().names_own_thread() => {
            let resume = has_transcript(inner, &session, agent, id);
            match crate::chats::agent_line(inner, &session, &row, id, resume)? {
                (line, false) if resume => agent.adapter().terminal_line(&agent.adapter().with_settings(&line, &settings, false), id),
                (line, _) => agent.adapter().with_settings(&line, &settings, false),
            }
        }
        (Some(id), Kind::Chat) => match crate::chats::agent_line(inner, &session, &row, id, true)? {
            (line, true) => agent.adapter().with_settings(&line, &settings, false),
            (line, false) => agent.adapter().terminal_line(&agent.adapter().with_settings(&line, &settings, false), id),
        },
        (None, Kind::Chat) => agent.adapter().with_settings(&crate::chats::agent_line(inner, &session, &row, "", false)?.0, &settings, false),
        (None, Kind::Code) => agent.adapter().with_settings(&own, &settings, false),
    };
    // The line must run the slot's own agent: another agent given this slot's conversation id cannot resume it.
    if let (Some(runs), Some(slot_agent)) = (identity_of(&line), &identity)
        && runs.driver != slot_agent.adapter_name()
    {
        return Err(RpcError::new(ErrorKind::Conflict, format!("agent {} of session {} runs {}, and its start line would run {}: {line}", key.agent, record.id, slot_agent.driver, runs.driver))
            .hint("nothing was started; the agent stays in the conversation view"));
    }
    let line = terminal_launch(inner, identity.as_ref(), &line);
    let after = if session.kind == Kind::Chat { agent_sessions::AfterAgent::Close } else { agent_sessions::AfterAgent::Shell };
    let argv = agent_sessions::agent_terminal_argv(inner, &agent_sessions::login_shell(), Path::new(&session.path), identity.as_ref(), &line, None, after)?;
    let mut spec = run_spec(inner, &record, None, &key.agent, Role::Agent, argv);
    spec.labels.extend(identity_labels(identity.as_ref()));
    if session.kind == Kind::Code {
        spec.labels.insert(AGENT_COMMAND_LABEL.to_owned(), command.clone());
    }
    if let Some(id) = &row.conversation {
        spec.labels.insert(AGENT_SESSION_LABEL.to_owned(), id.clone());
    }
    if starting.ended() {
        return Err(crate::agent_launches::ended_meanwhile());
    }
    if let Some(hook) = &inner.options.agent_start_hook {
        hook(crate::AgentStartStep::OpeningTerminal);
    }
    crate::agent_launches::run_checked(inner, &spec, identity.as_ref(), &line)
}

/// Publishes the session with the terminals it has now, after agent `key` got one.
fn show_terminals(inner: &Arc<Inner>, session: &Session, key: &ConvKey) -> Result<(), RpcError> {
    let terminals = agent_sessions::live_terminals(inner, session);
    let mut state = inner.state();
    agent_sessions::publish_with_terminals(&mut state, &session.id, terminals, "session.updated")?;
    publish_changed(&mut state, key);
    Ok(())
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
    let hooks = session_hooks_dir(inner, driver);
    terminal_start(driver, line, hooks.as_deref())
}

/// The folder of ktrlr's session hooks for `driver`, written. Hooks that cannot be written start the terminal without them.
fn session_hooks_dir(inner: &Inner, driver: &Driver) -> Option<PathBuf> {
    let ktrl = match std::env::current_exe() {
        Ok(ktrl) => ktrl,
        Err(e) => {
            tracing::warn!("cannot find the ktrl binary for the agent's session hooks: {e}");
            return None;
        }
    };
    match crate::agent_wiring::session_hooks(&crate::agent_wiring::dir(&inner.options.paths.data_home), driver, &ktrl, &inner.options.paths.socket) {
        Ok(dir) => dir,
        Err(e) => {
            tracing::warn!(error = %e, agent = %driver.name, "cannot write the agent's session hooks; a new conversation in the terminal goes unseen");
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
    Some(resuming(inner, agent, identity, command, id))
}

fn resuming(inner: &Inner, agent: Agent, identity: Option<&Identity>, command: &str, id: &str) -> String {
    let registry = inner.agent_drivers.registry();
    match identity.and_then(|i| registry.get(&i.driver)) {
        Some(driver) => built_line(driver, command, driver::Conversation::Resume(id), &[]),
        None => agent.adapter().terminal_line(command, id),
    }
}

/// The line that starts a new conversation of `command` under `id`, for an agent that takes its id up front (claude,
/// pi). None for any other program.
pub(crate) fn fresh_line(inner: &Inner, identity: Option<&Identity>, command: &str, id: &str) -> Option<String> {
    let registry = inner.agent_drivers.registry();
    let driver = registry.get(&identity?.driver)?;
    (driver.session.id == IdSource::Ktrlr && !driver.session.new.is_empty()).then(|| built_line(driver, command, driver::Conversation::New(id), &[]))
}

/// The line a new agent terminal starts with, and the conversation id it gives the agent: claude and pi start a new
/// conversation under a new id, so its conversation view never resumes another agent's in the same folder. None for
/// any other program: codex picks its own thread id.
pub(crate) fn launch_line(inner: &Inner, identity: Option<&Identity>, command: &str) -> Option<(String, String)> {
    let id = sessions::new_uuid();
    Some((fresh_line(inner, identity, command, &id)?, id))
}

/// Moves the agent transcripts of `chats` from where the agent filed them for working folder `from` to where it files them for
/// `to`, so a chat whose folder changes still resumes. Every agent of a chat has its own transcript. claude and pi key a transcript by
/// folder; codex finds threads by id and needs nothing. An agent with no transcript is skipped. A transcript already at the destination
/// is an error naming the file, and nothing is overwritten.
pub(crate) fn carry_transcripts(inner: &Arc<Inner>, chats: &[Session], from: &Path, to: &Path) -> Result<(), RpcError> {
    let mut held = Vec::new();
    for chat in chats {
        for row in agent_rows::rows(&inner.state(), &chat.id) {
            let Some(id) = row.conversation.clone() else { continue };
            if let Some(agent) = Agent::stored(agent_rows::runs(&row).1.as_ref()) {
                held.push((agent, id));
            }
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
        if target.exists() {
            return Err(RpcError::new(ErrorKind::Conflict, format!("{} already exists; nothing was moved over it", target.display())));
        }
        store::file_copy(store.as_ref(), &file, &target, to)
            .and_then(|()| std::fs::remove_file(&file))
            .map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot move {}: {e}", file.display())))?;
    }
    Ok(())
}

/// Copies the transcript of conversation `id` into the folder the agent files `session`'s conversations under, when it has one only
/// under another checkout's, so the agent can resume it here. The other checkout keeps its own: the two go on apart. Nothing happens
/// for an agent that finds its conversations by id (codex), for an id with no transcript, and for one this folder has already.
/// Answers the file it copied.
pub(crate) fn bring_transcript(inner: &Inner, session: &Session, identity: Option<&Identity>, id: &str) -> Result<Option<PathBuf>, RpcError> {
    let Some(store) = Agent::stored(identity).and_then(|agent| agent.adapter().store(inner)) else { return Ok(None) };
    if store.has(Some(&session.path), id) {
        return Ok(None);
    }
    let cwd = Path::new(&session.path);
    let (Some(folder), Some(file)) = (store.folder(cwd), store.file(&session.path, id)) else { return Ok(None) };
    match store::file_copy(store.as_ref(), &file, &folder.join(file.file_name().expect("a transcript file has a name")), cwd) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => Err(RpcError::new(ErrorKind::Unavailable, format!("cannot copy the conversation {} to this session's folder: {e}", file.display()))),
        _ => Ok(Some(file)),
    }
}

/// Whether `folder` has a copy of its own of conversation `id`. Never for an agent that keeps one for every folder (codex).
pub(crate) fn has_own_copy(inner: &Inner, identity: Option<&Identity>, folder: &str, id: &str) -> bool {
    Agent::stored(identity).and_then(|agent| agent.adapter().store(inner)).is_some_and(|store| store.folder(Path::new(folder)).is_some() && store.has(Some(folder), id))
}

/// Refuses conversation `id` when a new session's agent could not continue it. An agent starts a new conversation without a word
/// when it has none to resume, which a create that asked for one must not do.
pub(crate) fn check_resume(inner: &Arc<Inner>, identity: Option<&Identity>, command: &str, id: &str) -> Result<(), RpcError> {
    let Some(agent) = Agent::stored(identity) else {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{} is not an agent whose conversations ktrlr can resume", program(command))));
    };
    let copies = match agent.adapter().store(inner) {
        Some(store) => {
            if store.file("", id).is_none() {
                return Err(RpcError::new(ErrorKind::NotFound, format!("{} has no conversation {id:?} on this machine", agent.as_str())).hint("ktrl conversation past lists the ones it has"));
            }
            store.folder(Path::new("/")).is_some()
        }
        None if !opens_in_conversation(inner, identity) && !resuming(inner, agent, identity, command, id).contains(id) => {
            return Err(RpcError::new(ErrorKind::Invalid, format!("{} resumes a past conversation only in the conversation view", agent.as_str()))
                .hint(format!("ktrl agent view {} conversation opens its new agents there", agent.as_str())));
        }
        None => false,
    };
    // claude and pi go on from a copy. Two processes on one codex thread would write over each other.
    if !copies && let Some(session) = history::running_in(inner, id) {
        return Err(RpcError::new(ErrorKind::Conflict, format!("session {session} runs {} conversation {id:?} now", agent.as_str())).hint("go on there, or close that agent first"));
    }
    Ok(())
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

/// The conversation agent `agent` names, refusing one that is not in the conversation view.
fn conversation_session(inner: &Arc<Inner>, reference: &str, agent: Option<&str>) -> Result<(Slot, Agent), RpcError> {
    let session = resolve(&inner.state(), reference)?;
    let slot = slot(inner, &session, agent)?;
    let agent = in_view(&slot);
    if slot.view() == AgentView::Conversation && session.state != SessionState::Active {
        return Err(RpcError::new(ErrorKind::Conflict, format!("session {} is not active; start it first", session.id)));
    }
    agent.map(|agent| (slot, agent))
}

/// The program of an agent in the conversation view. Refuses one in its terminal.
fn in_view(slot: &Slot) -> Result<Agent, RpcError> {
    let session = &slot.session.id;
    if slot.view() != AgentView::Conversation {
        return Err(RpcError::new(ErrorKind::Conflict, format!("session {session} shows this agent in a terminal"))
            .hint(format!("switch it first: ktrl conversation switch {session} conversation --agent {}", slot.agent_name())));
    }
    slot.agent().ok_or_else(|| RpcError::new(ErrorKind::Invalid, format!("session {session} runs {}, which has no conversation view yet", slot.program())))
}

/// Shows why agent `key` did not start. Not on an agent that left the view meanwhile: that is no failure of its own.
fn note_failed_start(state: &mut State, key: &ConvKey, error: RpcError) {
    let shown = agent_rows::row(state, &key.session, &key.agent).is_ok_and(|row| row.state != AgentState::Closed && agent_rows::in_conversation(&row));
    if let Some(conversation) = state.conversations.by_key.get_mut(key).filter(|_| shown) {
        conversation.error = Some(error.message);
    }
}

fn send(inner: &Arc<Inner>, input: ConversationSendIn) -> Result<ConversationView, RpcError> {
    send_with(inner, input, false)
}

/// The zero-width space that goes before every approved message. It is not white space to any trim, and no agent reads it as a command
/// character, so no agent finds a `/` or `!` at the start of the message whatever the guest put first (a byte order mark, a control
/// character, white space).
const KEEP_PLAIN: char = '\u{200B}';

/// `text` as a message that no agent runs as a command. claude and pi run a message that starts with `/` as a command or a skill, and
/// an agent may take a leading `!` as a shell line; there is no escape for either. Which characters an agent skips before it looks for
/// the command character is the agent's own business, so the guard does not guess: every approved message gets the character in front,
/// and a message that has it already is left as it is, so a message sent again does not get a second one.
pub(crate) fn plain_for_agent(text: &str) -> String {
    if text.starts_with(KEEP_PLAIN) { text.to_owned() } else { format!("{KEEP_PLAIN}{text}") }
}

/// Whether `input` sends again a message that came from a guest's approved proposal and went back as not sent.
fn replaces_an_approved_message(inner: &Arc<Inner>, session: &str, agent: Option<&str>, input: &ConversationSendIn) -> bool {
    let Some(replaces) = &input.replaces else { return false };
    let Ok(key) = queue::key_of(inner, session, agent).map(|(key, ..)| key) else { return false };
    inner.state().conversations.by_key.get(&key).is_some_and(|c| c.is_approved(replaces))
}

/// Sends a message a guest proposed and the host approved (`share.approve`), through the send `conversation.send` uses, at the moment
/// the host would send it: an agent with no steer holds it in the queue until the turn ends. It is only ever text: it never goes to
/// `conversation.shell`, it carries no author and no note, and the agent is not left a way to read a word of it as a command
/// (`plain_for_agent`, `Attachments::verbatim`). This is the one place a guest's words reach an agent.
/// Answers the id of the user row the message became, or none when it was queued: its row appears when it goes to the agent.
///
/// `through` says who let the message through. An Editor's message, which no person approved, goes only while its ticket holds, checked
/// under the same state lock hold that puts the message in the agent's pipe, also when it waited in the queue. `LetThrough::Brake` is
/// written at once or refused, and only while the brake still holds: codex takes its approval policy and sandbox when its process starts,
/// and a mode switch ends that process under the same lock, so a message in the pipe went to the process the brake judged.
/// `LetThrough::Yes` skips the brake and may wait in the queue: a person at the host said yes to every mode for this share.
///
/// `conversation` is the one the share is about. The approval ran off the state lock, so the slot may have moved to another conversation
/// since (`/new`, `/resume`); the text then does not go there. A move between this check and the send is not caught.
pub(crate) fn send_approved(inner: &Arc<Inner>, session: &str, agent: &str, conversation: Option<&str>, text: &str, through: &LetThrough) -> Result<Option<String>, RpcError> {
    still_holds(&inner.state(), session, agent, conversation)?;
    let input = ConversationSendIn { session: session.to_owned(), terminal: Some(agent.to_owned()), agent: None, text: plain_for_agent(text), attachments: Vec::new(), start: false, replaces: None };
    let queued_as = match through {
        LetThrough::Person { .. } => Some(None),
        LetThrough::Yes(ticket) => Some(Some(ticket.as_str())),
        LetThrough::Brake(_) => None,
    };
    if let Some(id) = queued_as
        && queue::hold_until_turn_ends(inner, &input, true, id, through.approval())?.is_some()
    {
        return Ok(None);
    }
    let sender = match through {
        LetThrough::Person { share, proposal } => Sender::Approved { share, proposal },
        LetThrough::Brake(ticket) => Sender::Editor { brake: true, ticket },
        LetThrough::Yes(ticket) => Sender::Editor { brake: false, ticket },
    };
    send_item(inner, input, true, sender).map(|(_, became)| match became {
        Became::Item(id) => Some(id),
        Became::Queued(_) => None,
    })
}

/// Whether a message sent to conversation `key` now would wait in the queue instead of reaching the agent. A message the brake lets through
/// never waits: the host's mode may change before it goes.
pub(crate) fn send_would_wait(state: &State, key: &ConvKey) -> bool {
    queue::waits_for_turn_end(state, key) || queue::goes_before_a_message(state, key)
}

/// Refuses when the slot of `agent` in `session` no longer holds the conversation a share began on, or may be about to leave it
/// (`Conversation::unsettled`). `share.approve` asks under the lock before it marks a proposal approved, so a moved slot leaves the
/// proposal waiting; `send_approved` asks again for a move in between.
pub(crate) fn still_holds(state: &State, session: &str, agent: &str, conversation: Option<&str>) -> Result<(), RpcError> {
    let held = state.sessions.agent(session, agent).ok().and_then(|row| row.conversation);
    let unsettled = state.conversations.by_key.get(&ConvKey::new(session, agent)).is_some_and(Conversation::unsettled);
    if unsettled || slot_moved_on(conversation, held.as_deref()) {
        return Err(RpcError::new(ErrorKind::Conflict, "the agent's conversation changed since the share began, so the message was not sent"));
    }
    Ok(())
}

/// Whether a slot that holds `held` no longer holds the conversation `expected`. No expected conversation means the share never learned one.
fn slot_moved_on(expected: Option<&str>, held: Option<&str>) -> bool {
    expected.is_some_and(|expected| held != Some(expected))
}

/// Whether a message to `agent` of `session` has somewhere to go: the conversation is shown and its session runs. `share.approve` asks
/// before it marks a proposal approved, since an approved one is never sent again.
pub(crate) fn can_take_message(inner: &Arc<Inner>, session: &str, agent: &str) -> Result<(), RpcError> {
    conversation_session(inner, session, Some(agent)).map(|_| ())
}

/// Who let a guest's message through to the agent (`send_approved`). An Editor's carries its ticket, which the share holds
/// (`share::editor_may_write`): it goes only while the ticket does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LetThrough {
    /// The host approved proposal `proposal` of share `share`. Its logged decision is bound to the row or queued prompt it becomes, under
    /// the lock that makes that row or prompt, so no view sees the row before the log names it (`share::sender_of`).
    Person { share: String, proposal: String },
    /// An Editor's, while the agent asks before it changes anything: written now or refused, never queued.
    Brake(String),
    /// An Editor's, after a person at the host said yes for the share: it goes as the host's own would, through the queue when the agent
    /// holds it.
    Yes(String),
}

impl LetThrough {
    pub(crate) fn ticket(&self) -> Option<&str> {
        match self {
            LetThrough::Person { .. } => None,
            LetThrough::Brake(ticket) | LetThrough::Yes(ticket) => Some(ticket),
        }
    }

    /// The share and proposal of a host's approval.
    pub(crate) fn approval(&self) -> Option<(&str, &str)> {
        match self {
            LetThrough::Person { share, proposal } => Some((share, proposal)),
            LetThrough::Brake(_) | LetThrough::Yes(_) => None,
        }
    }
}

/// Who a message comes from, which says what it waits for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sender<'a> {
    /// Goes behind the prompts that wait when the agent is about to take those.
    Person,
    /// A guest's message that the host approved (`LetThrough::Person`): waits as `Person` does.
    Approved { share: &'a str, proposal: &'a str },
    /// A guest's message that no person approved, which goes only while its ticket holds. With `brake` it is written now or refused, and only
    /// while the brake holds; without, a person said yes for the share and it waits behind the queue as `Person` does.
    Editor { brake: bool, ticket: &'a str },
    /// A prompt whose turn in the queue has come.
    Queue { prompt: &'a str },
}

fn send_with(inner: &Arc<Inner>, input: ConversationSendIn, verbatim: bool) -> Result<ConversationView, RpcError> {
    send_item(inner, input, verbatim, Sender::Person).map(|(view, _)| view)
}

enum Became {
    /// The user row with this id.
    Item(String),
    /// The waiting prompt with this id.
    Queued(String),
}

/// `send_with`, and what the message became.
fn send_item(inner: &Arc<Inner>, input: ConversationSendIn, verbatim: bool, sender: Sender<'_>) -> Result<(ConversationView, Became), RpcError> {
    let braked = matches!(sender, Sender::Editor { brake: true, .. });
    let ticket = match sender {
        Sender::Editor { ticket, .. } => Some(ticket),
        Sender::Queue { prompt } if crate::share::is_editor_prompt(prompt) => Some(prompt),
        Sender::Person | Sender::Approved { .. } | Sender::Queue { .. } => None,
    };
    if input.start && resolve(&inner.state(), &input.session)?.state == SessionState::Stopped {
        agent_sessions::start(inner, &input.session)?;
    }
    let (slot, agent) = conversation_session(inner, &input.session, input.terminal.as_deref())?;
    // Before the agent starts for a message that cannot go: the check under the lock below is the one that counts.
    let stops_before = {
        let state = inner.state();
        may_go(&state, &slot.key, braked, ticket)?;
        queue::stop_changes(&state, &slot.key)
    };
    let attachments = Attachments { verbatim, ..Attachments::read(&input.attachments, agent.adapter().takes_image_bytes())? };
    load(inner, &slot, agent)?;
    let from = turn_changes::before_send(inner, &slot.key);
    let (stdin, message, tickets) = {
        let (stdin, mut state) = running(inner, &slot)?;
        may_go(&state, &slot.key, braked, ticket)?;
        // A level that left Skip, or a turn that began, after `hold_until_turn_ends` looked is caught here, under the lock that writes the
        // message: the snapshot above takes a while, and another send or the end of a replay can start a turn in it.
        let waits = queue::waits_for_turn_end(&state, &slot.key);
        let turn_began = waits && state.conversations.by_key.get(&slot.key).is_some_and(|c| in_turn(c.status));
        if matches!(sender, Sender::Person | Sender::Approved { .. } | Sender::Editor { brake: false, .. })
            && (waits || queue::goes_before_a_message(&state, &slot.key) || (ticket.is_some() && queue::owes_mode_to_editors(&state, &slot.key)))
            && let Some(queued) = queue::add_last(inner, &mut state, &slot, &input, verbatim, ticket)?
        {
            // The message is in the queue, so a failure here is no failed send: the person would send it twice.
            if turn_began && let Err(e) = queue::put_first(&mut state, &slot.key, &queued) {
                tracing::warn!(conversation = %slot.key.address(), "cannot put a message for the running turn first in the queue: {}", e.message);
            }
            if queue::stop_changes(&state, &slot.key) == stops_before {
                queue::go_on_for_message(&mut state, &slot.key, &input.text);
            }
            if let Sender::Approved { share, proposal } = sender {
                crate::share::bind_approval(&state, share, proposal, &queued);
            }
            drop(state);
            end_unless_ready(inner, &slot.key);
            queue::deliver_next(inner, &slot.key);
            return view_of(&inner.state(), &slot.key, agent.as_str(), false).map(|view| (view, Became::Queued(queued)));
        }
        // The queue's own prompts looked before the snapshot too. A person's send, Send now or the queue can begin a turn in it, and a share
        // can leave Skip.
        if let Sender::Queue { prompt } = sender
            && (queue::turn_takes_no_prompt(&state, &slot.key) || queue::owes_mode(&state, &slot.key) || (ticket.is_some() && queue::owes_mode_to_editors(&state, &slot.key)))
        {
            queue::wait_again(&mut state, &slot.key, prompt)?;
            return view_of(&state, &slot.key, agent.as_str(), false).map(|view| (view, Became::Queued(prompt.to_owned())));
        }
        // Unique across daemons: a hosted agent outlives the daemon that started it, and the next daemon replays the
        // earlier daemon's messages (`host::Link::note`). A counter that starts again at 1 gave a new message the id of
        // a replayed one, and the transcript kept the old item in its place.
        let id = format!("{MESSAGE_ID}{}", sessions::new_uuid());
        if let Some(ticket) = ticket {
            crate::share::editor_wrote(&mut state, ticket, &id);
        }
        match sender {
            Sender::Approved { share, proposal } => crate::share::bind_approval(&state, share, proposal, &id),
            Sender::Queue { prompt } if ticket.is_none() => crate::share::rebind_approval(&state, &slot.key.session, prompt, &id),
            Sender::Person | Sender::Editor { .. } | Sender::Queue { .. } => {}
        }
        if verbatim && let Some(replaces) = &input.replaces {
            queue::carry_unsent_guest(&state, &slot.key, replaces, &input.text, &id);
        }
        let conversation = entry(&mut state, &slot.key, agent);
        if verbatim {
            conversation.approved_items.insert(id.clone());
        }
        if let Some(replaces) = &input.replaces {
            take_unsent(conversation, replaces)?;
        }
        compact(inner, &slot, agent, conversation);
        let now = now_ms();
        // The bubble shows the person's words and a thumbnail per image; the files that are not images show as the
        // paths the agent got.
        let images: Vec<_> = attachments.images.iter().map(|path| conversation.transcript.images.file(path)).collect();
        let shown = attachments.files_in_text(&input.text);
        // A guest's approved text is never a command (`plain_for_agent`).
        let leaves = !verbatim && conversation.leaves(&input.text);
        // A skill or the agent's own command must stay the message's start, so runs wait for a plain message. The list names `/new` only as
        // another name of `/clear`.
        let plain = !leaves && !skills::runs_skill(&conversation.commands, &shown) && !skills::runs_command(&conversation.commands, &shown);
        // A typed skill shows as the skill's row, as the transcript file has it; its Markdown comes only from the file.
        let item = if images.is_empty() && skills::runs_skill(&conversation.commands, &shown) {
            conversation.transcript.entry(&id, || Item { started_at: Some(now), ended_at: Some(now), ..skills::item(&id, &shown, "") }).clone()
        } else if images.is_empty() && skills::runs_command(&conversation.commands, &shown) {
            // The agent's own command is no message to it: it shows as a command row, which its output fills.
            conversation.transcript.entry(&id, || Item { started_at: Some(now), ended_at: Some(now), ..skills::command_item(&id, &shown) }).clone()
        } else {
            conversation.transcript.entry(&id, || Item { text: shown, started_at: Some(now), ended_at: Some(now), images, ..adapter::item(id.clone(), ItemKind::User) }).clone()
        };
        if !verbatim {
            conversation.sent_to_leave(&id, &input.text);
        }
        // A message sent while a turn runs joins it as a follow-up, so the turn keeps its start.
        let began = !in_turn(conversation.status) || conversation.turn_started_at.is_none();
        if began {
            conversation.turn_started_at = Some(now);
            conversation.unbegun = false;
            turn_changes::begin(conversation, from, now);
        } else if conversation.may_leave_by_itself() {
            conversation.held_from_guests.push(id.clone());
        }
        conversation.status = ConversationStatus::Working;
        conversation.error = None;
        conversation.refresh_activity();
        let mut runs = if plain { std::mem::take(&mut conversation.pending_shell) } else { Vec::new() };
        let took_runs = !runs.is_empty();
        let text = if runs.is_empty() { input.text.clone() } else { format!("{}{}", shell::for_agent(agent, &runs), input.text) };
        let mut records = conversation.driver.as_mut().map(|d| d.send(&text, &attachments)).unwrap_or_default();
        if let Some(driver) = &conversation.driver {
            records.iter_mut().for_each(|record| driver.name_message(record, &id));
        }
        if !conversation.replaying {
            keep_on_record(inner, &slot.key, conversation);
        }
        let draft = Draft { text: input.text.clone(), attachments: input.attachments.clone() };
        if let Some(link) = conversation.process.as_ref().and_then(|p| p.host.as_ref()) {
            // A run that ended while no agent process ran, or in one that has ended since, is in no live log: its row goes
            // back just before the message that carries it.
            let here = link.run();
            for run in runs.iter_mut().filter(|run| run.noted_in.as_deref() != Some(here.as_str())) {
                if let Some(row) = conversation.transcript.get(&run.row) {
                    link.note_at(row, link.applied());
                    run.noted_in = Some(here.clone());
                }
            }
            link.note_message(&item, &draft);
        }
        let waits_for_replay = conversation.replaying && records.is_empty();
        let last = records.len().saturating_sub(1);
        let tickets: Vec<Ticket> = records.iter().enumerate().map(|(n, record)| stdin.push(record, (n == last).then_some(id.as_str()))).collect();
        if let Some(text) = conversation.driver.as_ref().and_then(|d| records.iter().find_map(|record| d.message_text(record))) {
            conversation.unread.push(Unread { id: id.clone(), draft: draft.clone(), runs: runs.clone(), verbatim, text });
        }
        conversation.pending.push(Pending { id: id.clone(), began, draft, runs, way: tickets.last().cloned().map_or(Way::Held, Way::Sent) });
        // Only the end of a replay tells whether a held message begins a turn, or waits for one behind the stop that ended it.
        if began && !waits_for_replay && !crate::late_answers::is_late_answer(&input.text) {
            queue::set_stopped(&mut state, &slot.key, false);
        }
        // The agent says that it left only once the command ran, and a message sent before that goes to the new conversation.
        if leaves {
            crate::share::conversation_closed(&mut state, Some(&slot.key));
        }
        if input.replaces.is_some() {
            unsent::keep(inner, &state, &slot.key);
            publish_restarted(&mut state, &slot.key);
        } else if took_runs {
            unsent::keep(inner, &state, &slot.key);
        }
        if began {
            turn_changes::keep(inner, &state, &slot.key);
        }
        publish_item(&mut state, &slot.key, &item);
        publish_changed(&mut state, &slot.key);
        (stdin, id, tickets)
    };
    let item_id = message.clone();
    let (tell, told) = std::sync::mpsc::channel();
    let (deliverer, key) = (Arc::clone(inner), slot.key.clone());
    std::thread::Builder::new()
        .name("conversation-send".into())
        .spawn(move || {
            let outcome = deliver_message(&deliverer, &key, &message, &stdin, &tickets, || drop(tell.send(Ok(()))));
            let _ = tell.send(outcome);
        })
        .map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))?;
    if let Ok(Err(refused)) = told.recv_timeout(SEND_ANSWERS) {
        return Err(refused);
    }
    view_of(&inner.state(), &slot.key, agent.as_str(), false).map(|view| (view, Became::Item(item_id)))
}

/// Above every system's highest pid. `stop_process` kills the group of the pid it is given, and group 1 reads as "every process" on Linux.
#[cfg(test)]
const NO_SUCH_PID: u32 = i32::MAX as u32;

/// A codex conversation under `key` whose brake holds (Read only chosen and confirmed, settings locked to the host, host check clean) and
/// whose protocol cannot steer, so a message sent while `working` would wait for the turn to end. No codex steers that way today, which is
/// why only a test can reach the refusal for it.
#[cfg(test)]
pub(crate) fn install_a_braked_conversation_that_cannot_steer(state: &mut State, key: &ConvKey, working: bool) {
    use std::os::unix::net::UnixStream;
    let session = sessions::new_session(key.session.clone(), "one".into(), "/w".into(), String::new(), false, Default::default(), ktrlr_kernel::Timestamp(1));
    state.sessions.save(&session).unwrap();
    let identity = Identity::of("codex");
    let row = AgentRecord { mode: Some("read-only".into()), ..agent_rows::new_row(&key.session, &key.agent, "codex", Some(&identity), AgentView::Conversation) };
    state.sessions.upsert_agent(&row).unwrap();
    let (ours, _agents) = UnixStream::pair().unwrap();
    let limits = Limits::both(Duration::from_secs(60));
    let stdin = Arc::new(AgentInput::new(Pipe::new(ours).unwrap(), None, false, limits).unwrap());
    let conversation = state.conversations.by_key.entry(key.clone()).or_default();
    conversation.agent = Some(Agent::Codex);
    conversation.status = if working { ConversationStatus::Working } else { ConversationStatus::Idle };
    conversation.process = Some(Process { stdin, child: None, pid: NO_SUCH_PID, generation: 1, run: "r".into(), host: None });
    conversation.driver = Some(Box::new(acp::Fold::new("gemini", None, "/w")));
    conversation.reported_mode = Some("read-only".into());
    conversation.approval = Some(codex_host::Approval::of_reply(&json!({"approvalPolicy": "on-request", "sandbox": {"type": "readOnly", "networkAccess": false}, "approvalsReviewer": "user"})));
    conversation.host_check = Some(Ok(()));
}

/// Refuses an Editor's message when its ticket no longer holds, and with `brake` when the brake no longer holds or the message would wait in
/// the queue.
fn may_go(state: &State, key: &ConvKey, brake: bool, ticket: Option<&str>) -> Result<(), RpcError> {
    let not_sent = |why: String| RpcError::new(ErrorKind::Conflict, format!("{why}, so the message was not sent"));
    if let Some(ticket) = ticket {
        crate::share::editor_may_write(state, ticket).map_err(not_sent)?;
    }
    if brake {
        braking::brake(state, key).map_err(not_sent)?;
        if queue::owes_mode_to_editors(state, key) {
            return Err(not_sent("the agent has not gone back to its own mode yet".to_owned()));
        }
        if send_would_wait(state, key) {
            return Err(not_sent("the agent would hold the message until its turn ends".to_owned()));
        }
    }
    Ok(())
}

/// Writes the next waiting prompt of `key` if the conversation can take one now.
pub(crate) fn deliver_queued(inner: &Arc<Inner>, key: &ConvKey) {
    queue::deliver_next(inner, key);
}

/// The queue of conversation `key` changed outside it: a share took back an Editor's message that waited there.
pub(crate) fn queue_changed(state: &mut State, key: &ConvKey) {
    publish_changed(state, key);
}

/// The process's stdin, starting it when none runs, with the state locked while that process still is the conversation's.
fn running<'a>(inner: &'a Arc<Inner>, slot: &Slot) -> Result<(Input, crate::meter::StateGuard<'a>), RpcError> {
    // It can end between its start and the lock, and a message to it would begin a turn that nothing ends.
    for _ in 0..3 {
        let stdin = ensure_process(inner, slot)?;
        let state = inner.state();
        if state.conversations.by_key.get(&slot.key).and_then(|c| c.process.as_ref()).is_some_and(|process| Arc::ptr_eq(&process.stdin, &stdin)) {
            return Ok((stdin, state));
        }
    }
    Err(RpcError::new(ErrorKind::Unavailable, "the agent ends as soon as it starts").hint("open it in its terminal to see why"))
}

/// Waits until the agent has read message `id`, whose records are `tickets`. `went` runs once they are in its pipe whole. A short
/// message fits in the pipe of an agent that has read before and then stopped, so it is watched there too (`until_read`).
fn until_taken(inner: &Inner, key: &ConvKey, id: &str, stdin: &Input, tickets: &[Ticket], went: impl FnOnce()) -> Result<(), Stuck> {
    let limits = stdin.limits();
    input::wait_all(tickets, limits)?;
    went();
    stdin.started(limits.starts)?;
    match tickets.last() {
        Some(ticket) => until_read(inner, key, id, stdin, ticket),
        None => Ok(until_released(inner, key, id, limits.starts)?),
    }
}

/// Why a message did not get to the agent. `frozen`: the agent, stopped with the message unread, so that stays true.
struct Stuck {
    why: Undelivered,
    frozen: Option<group::Frozen>,
}

impl From<Undelivered> for Stuck {
    fn from(why: Undelivered) -> Stuck {
        Stuck { why, frozen: None }
    }
}

/// Waits until the agent has read message `id`, which is in its pipe whole. An agent that neither reads nor says anything for the
/// limit is stuck. One whose turn ran before the message is busy, however long it takes to read it: that time does not count.
fn until_read(inner: &Inner, key: &ConvKey, id: &str, stdin: &Input, ticket: &Ticket) -> Result<(), Stuck> {
    let limit = stdin.limits().unread;
    let mut last = None;
    let mut since = Instant::now();
    while !ticket.arrived() {
        if inner.stopping.load(Ordering::SeqCst) {
            return Err(Undelivered::Closed.into());
        }
        let (busy, pid, host) = {
            let state = inner.state();
            // Once it is not pending any more, whoever took it off the list has seen to it: a stop, or the end of the process.
            let Some(conversation) = state.conversations.by_key.get(key) else { return Ok(()) };
            let Some(pending) = conversation.pending.iter().find(|p| p.id == id) else { return Ok(()) };
            let Some(process) = conversation.process.as_ref().filter(|p| Arc::ptr_eq(&p.stdin, stdin)) else { return Ok(()) };
            (!pending.began && conversation.turn_runs(), process.pid, process.host.clone())
        };
        let signs = || Some((host.as_ref().map(host::Link::said), ticket.unread()));
        let now = signs();
        if busy || now != last {
            (last, since) = (now, Instant::now());
        }
        if since.elapsed() >= limit {
            // It could wake up after the last look, and act on a message that shows as not sent. So the last look is at a stopped agent.
            let frozen = group::Frozen::new(pid);
            std::thread::sleep(WAIT_POLL);
            if signs() == last {
                return Err(Stuck { why: Undelivered::Stalled, frozen: Some(frozen) });
            }
        }
        std::thread::sleep(WAIT_POLL);
    }
    Ok(())
}

/// Waits until the fold lets go of message `id`, which it holds until the agent's thread is open or a replay ends. From there
/// `push_released` watches it.
fn until_released(inner: &Inner, key: &ConvKey, id: &str, within: Duration) -> Result<(), Undelivered> {
    let deadline = Instant::now() + within;
    let held = || inner.state().conversations.by_key.get(key).is_some_and(|c| c.pending.iter().any(|p| p.id == id && matches!(p.way, Way::Held)));
    while held() {
        if inner.stopping.load(Ordering::SeqCst) {
            return Err(Undelivered::Closed);
        }
        if Instant::now() >= deadline {
            return Err(Undelivered::Stalled);
        }
        std::thread::sleep(WAIT_POLL);
    }
    Ok(())
}

/// Sees message `id` to the agent (`until_taken`). When the agent does not take it, the message goes back to the person as
/// not sent. The turn it began never was, and an agent that reads nothing cannot begin another, so its process ends: the
/// next message starts it again with its conversation. A turn that ran before the message keeps running.
fn deliver_message(inner: &Arc<Inner>, key: &ConvKey, id: &str, stdin: &Input, tickets: &[Ticket], went: impl FnOnce()) -> Result<(), RpcError> {
    let Err(Stuck { why: refused, frozen }) = until_taken(inner, key, id, stdin, tickets, went) else { return Ok(()) };
    let not_sent = |why: &str| {
        Err(RpcError::new(ErrorKind::Unavailable, format!("the message was not sent. {why}")).hint("send it again with replaces set to the id in detail.not_sent").detail(json!({ "not_sent": id })))
    };
    // `close_inputs` kept it, or the next daemon takes the agent over and finds it unsent in the notes.
    if inner.stopping.load(Ordering::SeqCst) {
        return not_sent(CUT_BY_RESTART);
    }
    let started = stdin.reads() && !tickets.is_empty();
    let reason = match refused {
        Undelivered::Closed => ENDED_UNREAD,
        _ if !started => NEVER_STARTED,
        _ => NEVER_READ,
    };
    let error = if started {
        "The agent stopped reading messages, so Ktrlr ended it. Send your message again: the agent starts where it left off."
    } else {
        "The agent did not start, so Ktrlr ended it. Send your message again to start it once more."
    };
    let mut state = inner.state();
    let ended = state.conversations.by_key.get_mut(key).and_then(|conversation| {
        let began = conversation.pending.iter().find(|p| p.id == id)?.began;
        let process = conversation.process.as_ref().filter(|p| Arc::ptr_eq(&p.stdin, stdin));
        if let Some(link) = process.and_then(|process| process.host.as_ref()) {
            link.note_gone(id);
        }
        // The turn it joined can be over by now, and then an agent that reads nothing is as stuck as one it would have begun.
        let in_the_way = began || !started || !conversation.turn_runs();
        // Nothing takes a record back that went in whole, nor one in a blocking pipe (Windows): the agent could still read it later.
        let ends = process.is_some() && refused != Undelivered::Closed && (in_the_way || frozen.is_some() || cfg!(not(unix)));
        // Before the message goes back, while the process can still tell that it waits unread.
        let process = if ends { conversation.take_process() } else { None };
        conversation.give_back(reason, |p| p.id == id);
        if ends {
            conversation.hint_unsent(error, |item| item.id == id);
        }
        process
    });
    unsent::keep(inner, &state, key);
    let unsent = state.conversations.by_key.get(key).and_then(|c| c.not_sent.iter().find(|item| item.id == id)).cloned();
    if let Some(item) = &unsent {
        publish_item(&mut state, key, item);
        crate::share::message_not_delivered(&mut state, key, id);
    }
    let ends = ended.is_some();
    if let Some(process) = ended {
        end_taken(inner, &mut state, key, process, error);
        if let Some(frozen) = frozen {
            frozen.kill();
        }
    }
    drop(state);
    tracing::warn!(conversation = %key.address(), ended = ends, "a message did not reach the agent: {reason}");
    not_sent(reason)
}

/// Sees to it that an agent that is starting gets ready or ends. Queued prompts wait for it, and no send waits with them that would notice.
fn end_unless_ready(inner: &Arc<Inner>, key: &ConvKey) {
    let starting = |inner: &Inner| inner.state().conversations.by_key.get(key).filter(|c| c.status == ConversationStatus::Starting).and_then(|c| c.process.as_ref().map(|p| p.generation));
    let Some(generation) = starting(inner) else { return };
    let (watcher, watched) = (Arc::clone(inner), key.clone());
    let spawned = std::thread::Builder::new().name("conversation-start".into()).spawn(move || {
        let (inner, key) = (watcher, watched);
        let deadline = Instant::now() + inner.options.agent_patience.starts;
        let waits = || {
            let state = inner.state();
            state.conversations.by_key.get(&key).is_some_and(|c| c.status == ConversationStatus::Starting && c.process.as_ref().is_some_and(|p| p.generation == generation))
        };
        while waits() && !inner.stopping.load(Ordering::SeqCst) {
            if Instant::now() >= deadline {
                return end_agent(&inner, &key, generation, "The agent did not start, so Ktrlr ended it. Your next message starts it once more, and the queued messages go first.");
            }
            std::thread::sleep(WAIT_POLL);
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(conversation = %key.address(), "cannot watch the agent's start: {e}");
    }
}

/// Ends the process of generation `generation` of conversation `key`, which cannot go on, and says why in `error`. The
/// conversation stays with its items, and its next message starts the agent again.
fn end_agent(inner: &Arc<Inner>, key: &ConvKey, generation: u64, error: &str) {
    let mut state = state_once_read(inner, |ending| ending == key);
    let conversation = state.conversations.by_key.get_mut(key).filter(|c| c.process.as_ref().is_some_and(|p| p.generation == generation));
    if let Some(process) = conversation.and_then(Conversation::take_process) {
        end_taken(inner, &mut state, key, process, error);
    }
}

/// The state, once the agents of the conversations `ending` picks have read what waits in their pipes, or had `last_read` for it. For a
/// caller that then ends them: a healthy agent is at most a moment behind, and `Conversation::take_process` kills one that has not read.
fn state_once_read(inner: &Inner, ending: impl Fn(&ConvKey) -> bool) -> crate::meter::StateGuard<'_> {
    let deadline = Instant::now() + inner.options.agent_patience.last_read;
    loop {
        let state = inner.state();
        let waits = state.conversations.by_key.iter().any(|(key, conversation)| ending(key) && conversation.waits_in_pipe());
        if !waits || Instant::now() >= deadline || inner.stopping.load(Ordering::SeqCst) {
            return state;
        }
        drop(state);
        std::thread::sleep(LAST_READ_POLL);
    }
}

/// Ends `process`, which the caller took from conversation `key` because it cannot go on.
fn end_taken(inner: &Arc<Inner>, state: &mut State, key: &ConvKey, process: Process, error: &str) {
    let Some(conversation) = state.conversations.by_key.get_mut(key) else { return stop_process(Some(process)) };
    tracing::warn!(conversation = %key.address(), "ending an agent process that cannot go on: {error}");
    conversation.asking.clear();
    let earlier: HashSet<String> = conversation.not_sent.iter().map(|item| item.id.clone()).collect();
    conversation.end_with_process();
    conversation.hint_unsent(error, |item| !earlier.contains(&item.id));
    conversation.error = Some(error.to_owned());
    stop_process(Some(process));
    unsent::keep(inner, state, key);
    turn_changes::settle(inner, state, key);
    publish_restarted(state, key);
    publish_changed(state, key);
}

/// `conversation.dismiss`: drops a message the agent never took, for a person who does not want to send it again.
fn dismiss(inner: &Arc<Inner>, input: ConversationDismissIn) -> Result<ConversationView, RpcError> {
    let session = resolve(&inner.state(), &input.session)?;
    let slot = slot(inner, &session, input.terminal.as_deref())?;
    let agent = slot.agent().ok_or_else(|| RpcError::new(ErrorKind::Invalid, format!("{} runs no agent ktrlr knows", slot.command)))?;
    unsent::bring_back(inner, &slot.key, agent);
    let mut state = inner.state();
    take_unsent(entry(&mut state, &slot.key, agent), &input.item)?;
    unsent::keep(inner, &state, &slot.key);
    publish_restarted(&mut state, &slot.key);
    publish_changed(&mut state, &slot.key);
    view_of(&state, &slot.key, agent.as_str(), false)
}

fn take_unsent(conversation: &mut Conversation, id: &str) -> Result<(), RpcError> {
    let Some(at) = conversation.not_sent.iter().position(|item| item.id == id) else {
        return Err(RpcError::new(ErrorKind::NotFound, format!("the conversation has no unsent message {id}")).hint("it may be on its way again; conversation.show lists the items"));
    };
    conversation.not_sent.remove(at);
    Ok(())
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
/// it has no terminal to type into. `agent` picks the agent by its name. None when the text should go to a terminal instead (the
/// agent is in the terminal view, or the name is a terminal that is no agent's). The address it answers is the conversation's
/// (`conversation/<id>/<name>`), and the turn is the count of messages sent so far.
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
    let input = ConversationSendIn { session: session.id.clone(), terminal: Some(slot.key.agent.clone()), agent: None, text: text.to_owned(), attachments: Vec::new(), start: false, replaces: None };
    let (_, became) = send_item(inner, input, false, Sender::Person)?;
    if options.wait {
        let deadline = Instant::now() + Duration::from_secs_f64(options.timeout.unwrap_or(DEFAULT_WAIT_S));
        let goes_on = || -> Result<bool, RpcError> {
            let state = inner.state();
            let status = status(&state);
            if let Became::Queued(id) = &became
                && still_queued(inner, &state, &slot.key, id, status)?
            {
                return Ok(true);
            }
            Ok(matches!(status, ConversationStatus::Working | ConversationStatus::Starting))
        };
        while goes_on()? && Instant::now() < deadline && !inner.stopping.load(Ordering::SeqCst) {
            std::thread::sleep(WAIT_POLL);
        }
    }
    Ok(Some(sent_to(&inner.state(), &slot.key)))
}

/// Whether the prompt `id` a caller waits for has yet to reach the agent. Fails when it will not without something else happening first.
fn still_queued(inner: &Inner, state: &State, key: &ConvKey, id: &str, status: ConversationStatus) -> Result<bool, RpcError> {
    let unavailable = |why: &str, hint: &str| Err(RpcError::new(ErrorKind::Unavailable, format!("the agent of session {} did not get the message: {why}", key.session)).hint(hint));
    match queue::state_of(state, key, id)? {
        None => unavailable("it was taken out of the queue", "send it again if the agent should still get it"),
        Some(sessions::QueueState::Sent) => {
            let conversation = state.conversations.by_key.get(key);
            let returned = conversation.and_then(|c| {
                let item = c.left_queue_as.get(id)?;
                c.not_sent.iter().find(|unsent| unsent.id == *item)?.not_sent.as_ref()
            });
            returned.map_or(Ok(false), |not_sent| unavailable(&not_sent.reason, "conversation.show has it as an item with not_sent"))
        }
        // On its way: what the agent does meanwhile can be its answer to this very message.
        Some(sessions::QueueState::Written) => Ok(true),
        // A change of a setting ends the process and starts it again under the same hold.
        Some(_) if status == ConversationStatus::Stopped && !inner.conversation_starts.held(key) => {
            unavailable("it stopped, and the message waits in the queue", "the next message starts the agent and the queue goes on; ktrl conversation queue_remove takes the message out")
        }
        Some(_) if queue::is_stopped(state, key) => {
            unavailable("the queue is stopped, and the message waits in it", "the queue goes on when the next turn ends; ktrl conversation queue_send sends it now")
        }
        Some(_) if status == ConversationStatus::Blocked => unavailable("the agent waits on an answer, and the message waits in the queue", "answer it in the conversation view"),
        Some(_) => Ok(true),
    }
}

/// Keys for an agent in the conversation view. Only an interrupt (esc or ctrl+c) means anything there.
pub(crate) fn deliver_keys(inner: &Arc<Inner>, reference: &str, terminal: Option<&str>, keys: &[String]) -> Result<Option<SentOut>, RpcError> {
    let Some(slot) = agent_in_view(inner, reference, terminal)? else { return Ok(None) };
    if !keys.iter().all(|k| matches!(k.as_str(), "esc" | "escape" | "ctrl+c")) {
        return Err(RpcError::new(ErrorKind::Invalid, format!("session {} shows this agent in the conversation view, which takes text, not keys", slot.session.id))
            .hint("send text, or switch it back: ktrl conversation switch <session> terminal"));
    }
    interrupt(inner, &slot.key.session, Some(&slot.key.agent))?;
    Ok(Some(sent_to(&inner.state(), &slot.key)))
}

const DEFAULT_WAIT_S: f64 = 180.0;
const WAIT_POLL: Duration = Duration::from_millis(100);
/// How often to look whether an agent that is about to end has read its messages. The person waits for this.
const LAST_READ_POLL: Duration = Duration::from_millis(10);
/// How long a stopped agent gets to stand still before the last look at what it read.
const STANDS_STILL: Duration = Duration::from_millis(20);

/// The conversation `terminal` names, when it shows in the conversation view.
fn agent_in_view(inner: &Arc<Inner>, reference: &str, terminal: Option<&str>) -> Result<Option<Slot>, RpcError> {
    let session = resolve(&inner.state(), reference)?;
    if !agent_rows::rows(&inner.state(), &session.id).iter().any(|row| row.state != AgentState::Closed && agent_rows::in_conversation(row)) {
        return Ok(None);
    }
    let slot = match slot(inner, &session, terminal) {
        Ok(slot) => slot,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if slot.agent().is_none() {
        return Ok(None);
    }
    Ok((slot.view() == AgentView::Conversation).then_some(slot))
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
        // The replay may still hold the answer an earlier daemon sent. A second reply would go to the agent for a
        // request it has resolved, so the answer waits for the replay to end (`caught_up`).
        replay_conflict(conversation, &session.id, "answer again")?;
        let expired = conversation.expire(now_ms());
        if !expired.is_empty() {
            let went_idle = publish_expired(&mut state, &slot.key, &expired);
            drop(state);
            if went_idle {
                queue::deliver_next(inner, &slot.key);
            }
            state = inner.state();
        }
        let conversation = entry(&mut state, &slot.key, agent);
        let Some(held) = conversation.asking.remove(&input.request) else {
            return Err(RpcError::new(ErrorKind::NotFound, format!("no tool of session {} waits on request {}", session.id, input.request)));
        };
        let (Some(stdin), Some(driver)) = (conversation.process.as_ref().map(|p| Arc::clone(&p.stdin)), conversation.driver.as_mut()) else {
            return Err(RpcError::new(ErrorKind::Conflict, format!("the agent of session {} is not running", session.id)));
        };
        let allow = input.allow || input.answers.is_some();
        let record = driver.answer(&input.request, &held, allow, input.message.as_deref(), input.answers.as_ref(), input.mode.as_deref());
        driver.closed(&input.request);
        let changed = conversation.transcript.items.iter_mut().find(|i| i.tool.as_ref().is_some_and(|t| t.request.as_deref() == Some(input.request.as_str()))).map(|item| {
            let tool = item.tool.as_mut().expect("found by its tool");
            tool.request = None;
            tool.status = if allow { allowed(tool) } else { ToolStatus::Denied };
            stamp(item, now_ms());
            item.clone()
        });
        conversation.status = if conversation.asking.is_empty() { conversation.unblocked() } else { ConversationStatus::Blocked };
        conversation.refresh_activity();
        if let Some(item) = changed {
            publish_item(&mut state, &slot.key, &item);
        }
        publish_changed(&mut state, &slot.key);
        (stdin, record)
    };
    stdin.write(&record)?;
    // Before the queue goes on, so that the next prompt runs in the new mode.
    let own_request = input.mode.clone().filter(|_| !agent.adapter().takes_mode_with_answer());
    let mode_set = own_request.map(|mode| set_mode(inner, ConversationModeIn { session: slot.key.session.clone(), agent: None, terminal: Some(slot.key.agent.clone()), mode }));
    // A question asked outside a turn held the queue, and no turn ends after it.
    if inner.state().conversations.by_key.get(&slot.key).is_some_and(|c| c.status == ConversationStatus::Idle) {
        queue::deliver_next(inner, &slot.key);
    }
    if let Some(set) = mode_set {
        set.map_err(answered_without_the_mode)?;
    } else if let Some(mode) = input.mode {
        agent_rows::change(inner, &slot.key.session, &slot.key.agent, move |row| row.mode = Some(mode))?;
        let mut state = inner.state();
        publish_changed(&mut state, &slot.key);
        return view_of(&state, &slot.key, agent.as_str(), false);
    }
    view_of(&inner.state(), &slot.key, agent.as_str(), false)
}

/// The error of a mode that failed after the answer it came with went out: the caller must not answer again.
fn answered_without_the_mode(error: RpcError) -> RpcError {
    let message = format!("the answer was sent, but setting the mode failed: {}", error.message);
    RpcError { message, ..error }.hint("do not answer again; set the mode with conversation.mode")
}

/// The status of a call once it is allowed. The answer ends a question ktrlr made of an agent's dialog: no tool runs behind it, so no record will.
fn allowed(tool: &ktrlr_ops::agent::conversation::ToolCall) -> ToolStatus {
    if tool.name == ktrlr_ops::agent::conversation::QUESTION_TOOL { ToolStatus::Done } else { ToolStatus::Running }
}

/// Sends out the questions that closed because their time passed. Answers whether the conversation is idle now, so its queue can go on.
fn publish_expired(state: &mut State, key: &ConvKey, items: &[Item]) -> bool {
    items.iter().for_each(|item| publish_item(state, key, item));
    publish_changed(state, key);
    state.conversations.by_key.get(key).is_some_and(|c| c.status == ConversationStatus::Idle)
}

/// Closes the questions of process `generation` as their times pass, on a thread of its own that ends with the last of them.
fn watch_expiries(inner: &Arc<Inner>, key: &ConvKey, generation: u64) {
    let (inner, key) = (Arc::clone(inner), key.clone());
    let watch = move || {
        while !inner.stopping.load(Ordering::SeqCst) {
            let mut state = inner.state();
            let Some(conversation) = state.conversations.by_key.get_mut(&key).filter(|c| c.process.as_ref().is_some_and(|p| p.generation == generation)) else { return };
            let closed = conversation.expire(now_ms());
            let next = conversation.expiries.values().min().copied();
            let went_idle = !closed.is_empty() && publish_expired(&mut state, &key, &closed);
            drop(state);
            if went_idle {
                queue::deliver_next(&inner, &key);
            }
            let Some(next) = next else { return };
            // In steps, so that the thread ends soon after its question is answered or the daemon stops.
            std::thread::sleep(Duration::from_millis(next.saturating_sub(now_ms()).clamp(1, EXPIRY_STEP_MS)));
        }
    };
    if let Err(e) = std::thread::Builder::new().name("conversation-expiry".into()).spawn(watch) {
        tracing::warn!("cannot watch a question's time: {e}");
    }
}

/// Follows the background subagents of a conversation in their status files, on a thread of its own that ends with the last of them. It
/// outlives the agent's process, as they do.
fn watch_background_runs(inner: &Arc<Inner>, key: &ConvKey) {
    {
        let mut state = inner.state();
        let Some(conversation) = state.conversations.by_key.get_mut(key) else { return };
        if conversation.background_watched || !conversation.transcript.runs.to_watch() {
            return;
        }
        conversation.background_watched = true;
    }
    let (watched, watched_key) = (Arc::clone(inner), key.clone());
    let watch = move || {
        while !watched.stopping.load(Ordering::SeqCst) && look_at_background_runs(&watched, &watched_key) {
            std::thread::sleep(watched.options.background_run_poll.min(BACKGROUND_STEP));
        }
    };
    if let Err(e) = std::thread::Builder::new().name("conversation-background".into()).spawn(watch) {
        tracing::warn!("cannot follow a conversation's background subagents: {e}");
        if let Some(conversation) = inner.state().conversations.by_key.get_mut(key) {
            conversation.background_watched = false;
        }
    }
}

/// Reads the status files that are due, without the state lock, and sends out what they changed. False when none is left to follow.
fn look_at_background_runs(inner: &Arc<Inner>, key: &ConvKey) -> bool {
    let looks = {
        let mut state = inner.state();
        let Some(conversation) = state.conversations.by_key.get_mut(key) else { return false };
        conversation.background_watched = conversation.transcript.runs.to_watch();
        if !conversation.background_watched {
            return false;
        }
        if conversation.replaying { Vec::new() } else { conversation.transcript.runs.due(inner.options.background_run_poll) }
    };
    if looks.is_empty() {
        return true;
    }
    let read: Vec<_> = looks.into_iter().map(|look| (look.read(), look)).collect();
    let mut state = inner.state();
    let Some(conversation) = state.conversations.by_key.get_mut(key) else { return false };
    if conversation.replaying {
        return true;
    }
    let gone = conversation.process.is_none();
    let mut changed: BTreeSet<String> = read.iter().flat_map(|(found, look)| pi::background::found(&mut conversation.transcript, look, found, gone)).collect();
    let moved = conversation.transcript.runs.take_moved();
    changed.extend(conversation.mark_subagents(changed.union(&moved).cloned().collect()));
    let mut items = Vec::new();
    // In the order of the conversation: a client puts each one it does not know last.
    for item in conversation.transcript.items.iter_mut().filter(|item| changed.contains(&item.id)) {
        if let Some(agent) = conversation.agent {
            adapter::set_tool_kind(agent.adapter(), item);
        }
        stamp(item, now_ms());
        items.push(item.clone());
    }
    if std::mem::take(&mut conversation.transcript.restarted) {
        publish_restarted(&mut state, key);
    } else {
        items.iter().for_each(|item| publish_item(&mut state, key, item));
    }
    true
}

/// Stops the agent's turn, as the host's own Stop does. A guest who is an Editor reaches it through the share's role worker.
pub(crate) fn interrupt(inner: &Arc<Inner>, reference: &str, terminal: Option<&str>) -> Result<ConversationView, RpcError> {
    let (slot, agent) = conversation_session(inner, reference, terminal)?;
    let mut state = inner.state();
    let conversation = entry(&mut state, &slot.key, agent);
    if let Some(running) = &conversation.shell {
        shell::stop(running);
        return view_of(&state, &slot.key, agent.as_str(), false);
    }
    let Some(process) = &conversation.process else { return view_of(&state, &slot.key, agent.as_str(), false) };
    let (stdin, generation) = (Arc::clone(&process.stdin), process.generation);
    let waits = conversation.replaying;
    let records = conversation.driver.as_mut().filter(|_| !waits).map(|d| d.interrupt()).unwrap_or_default();
    let taken = records.iter().map(|record| stdin.push(record, None)).last();
    let stops = in_turn(conversation.status) || conversation.status == ConversationStatus::Starting;
    if waits {
        conversation.stop_waits = Some(generation);
    }
    // They would go out after the stop, once the agent is ready. They wait in the stopped queue instead.
    let refused = conversation.driver.as_mut().map(|d| d.take_refused()).unwrap_or_default();
    let mut held = conversation.take_handed_back(&refused);
    if conversation.driver.as_mut().is_some_and(|d| d.drop_held()) {
        held.append(&mut conversation.take_held());
    }
    let stops_queue = stops || waits || !held.is_empty();
    if !held.is_empty() {
        requeue_held(inner, &mut state, &slot.key, held);
        publish_restarted(&mut state, &slot.key);
    }
    let conversation = entry(&mut state, &slot.key, agent);
    if conversation.unbegun {
        conversation.status = conversation.after_turn();
        conversation.end_turn();
        publish_changed(&mut state, &slot.key);
    } else if stops && !waits && conversation.stopping.is_none() {
        watch_stop(inner, &slot.key, conversation, generation, taken).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))?;
        publish_changed(&mut state, &slot.key);
    }
    // Also at a second Stop: a message sent since the first one asked the queue to go on.
    if stops_queue {
        queue::set_stopped(&mut state, &slot.key, true);
    }
    view_of(&state, &slot.key, agent.as_str(), false)
}

/// Shows the turn as stopping, until it ends or `end_unless_stopped` ends the agent.
fn watch_stop(inner: &Arc<Inner>, key: &ConvKey, conversation: &mut Conversation, generation: u64, taken: Option<Ticket>) -> std::io::Result<()> {
    let stop = REQUESTS.fetch_add(1, Ordering::Relaxed);
    conversation.stopping = Some(stop);
    conversation.refresh_activity();
    let (inner, key) = (Arc::clone(inner), key.clone());
    std::thread::Builder::new().name("conversation-stop".into()).spawn(move || end_unless_stopped(&inner, &key, generation, stop, taken)).map(drop)
}

/// Sees a stop through: an agent that does not take the interrupt, or takes it and goes on, has its process ended.
fn end_unless_stopped(inner: &Arc<Inner>, key: &ConvKey, generation: u64, stop: u64, taken: Option<Ticket>) {
    let patience = inner.options.agent_patience;
    let refused = taken.is_some_and(|ticket| ticket.wait(Limits::both(patience.takes_stop)).is_err());
    let (release, deadline) = (Instant::now() + patience.takes_stop, Instant::now() + patience.stops);
    let mut held = true;
    let waits = || inner.state().conversations.by_key.get(key).is_some_and(|c| c.stopping == Some(stop)) && !inner.stopping.load(Ordering::SeqCst);
    while waits() {
        if refused || Instant::now() >= deadline {
            return end_agent(inner, key, generation, "The agent did not react to Stop, so Ktrlr ended it. Your next message starts it where it left off.");
        }
        if held && Instant::now() >= release {
            held = false;
            let mut state = inner.state();
            let conversation = state.conversations.by_key.get_mut(key).filter(|c| c.stopping == Some(stop));
            if let Some((driver, process)) = conversation.and_then(|c| c.driver.as_mut().zip(c.process.as_ref())) {
                driver.release_interrupt().iter().for_each(|record| drop(process.stdin.push(record, None)));
            }
        }
        std::thread::sleep(WAIT_POLL);
    }
}

/// One of the settings an agent's row keeps.
#[derive(Clone, Copy)]
enum Setting {
    Mode,
    Model,
    Effort,
}

impl Setting {
    fn field(self, row: &mut AgentRecord) -> &mut Option<String> {
        match self {
            Setting::Mode => &mut row.mode,
            Setting::Model => &mut row.model,
            Setting::Effort => &mut row.effort,
        }
    }
}

/// Stores `value` as agent `key`'s setting (removes it for none) and tells the view, when it moved.
fn keep_setting(inner: &Arc<Inner>, key: &ConvKey, setting: Setting, value: Option<&str>) {
    if agent_rows::row(&inner.state(), &key.session, &key.agent).is_ok_and(|mut row| setting.field(&mut row).as_deref() == value) {
        return;
    }
    let value = value.map(str::to_owned);
    if let Err(e) = agent_rows::change(inner, &key.session, &key.agent, move |row| *setting.field(row) = value) {
        tracing::warn!(session = key.session, agent = key.agent, "cannot keep the agent's setting: {}", e.message);
        return;
    }
    publish_changed(&mut inner.state(), key);
}

/// Gives the row the settings of the conversation that the terminal left, where it has none: a new conversation has only the row to take
/// them from. A pick made since stays.
fn fill_after_terminal(inner: &Arc<Inner>, key: &ConvKey, settings: on_record::Values) {
    if settings == on_record::Values::default() {
        return;
    }
    let filled = agent_rows::change(inner, &key.session, &key.agent, move |row| {
        for (field, value) in [(&mut row.mode, settings.mode), (&mut row.model, settings.model), (&mut row.effort, settings.effort)] {
            *field = field.take().or(value);
        }
    });
    if let Err(e) = filled {
        tracing::warn!(conversation = %key.address(), "cannot keep the settings the terminal left: {}", e.message);
    }
}

/// Puts the pick that last worked back in place of the refused one. The person can have picked again before the refusal came, and a replay
/// brings old ones, so a setting that has another value by now stays.
fn undo_pick(inner: &Arc<Inner>, key: &ConvKey, setting: Setting, pick: &RefusedPick) {
    let moved_on = agent_rows::row(&inner.state(), &key.session, &key.agent).is_ok_and(|mut row| setting.field(&mut row).as_ref() != Some(&pick.value));
    if !moved_on {
        keep_setting(inner, key, setting, pick.works.as_deref());
    }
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
        conversation.commands_stale = false;
        moved = true;
    }
    if let Some(modes) = news.modes {
        conversation.modes = modes;
        moved = true;
    }
    if let Some(approval) = news.approval {
        let mode = approval.mode().to_owned();
        if conversation.approval.as_ref() != Some(&approval) || conversation.reported_mode.as_deref() != Some(mode.as_str()) {
            conversation.approval = Some(approval);
            conversation.reported_mode = Some(mode);
            moved = true;
        }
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

/// The conversation agent a call gives a new setting, and the guard that keeps any other caller from starting it until the setting is in
/// its row and it runs again. A start reads the row under the same guard, so no process has another setting than the row. The slot is read
/// under it too: a change that came first may have moved the row.
fn to_change<'a>(inner: &'a Arc<Inner>, session: &str, agent: Option<&str>) -> Result<(Starting<'a>, Slot, Agent), RpcError> {
    let key = conversation_session(inner, session, agent)?.0.key;
    let starting = hold_start(inner, &key);
    let (slot, agent) = conversation_session(inner, &key.session, Some(&key.agent))?;
    Ok((starting, slot, agent))
}

/// Whether the agent takes `mode` now. codex takes its approval policy and sandbox when the thread opens, so it needs a new process, which a
/// running turn or a replay holds off.
fn may_take_mode(conversation: &Conversation, agent: Agent, session: &str, mode: &str) -> Result<(), RpcError> {
    check_mode(conversation, agent, mode)?;
    if agent.adapter().sets_mode_live() {
        return Ok(());
    }
    replay_conflict(conversation, session, "change the mode again")?;
    if conversation.turn_runs() {
        return Err(RpcError::new(ErrorKind::Conflict, format!("the agent of session {session} is working")).hint("change the mode when its turn ends"));
    }
    Ok(())
}

fn set_mode(inner: &Arc<Inner>, input: ConversationModeIn) -> Result<ConversationView, RpcError> {
    let (starting, slot, agent) = to_change(inner, &input.session, input.terminal.as_deref())?;
    let session = &slot.session;
    // A pick that is refused must leave a share's Skip as it is: ending it drops what the agent owes, and nothing would switch it back.
    let (live, (stopped, items_changed)) = {
        let mut state = inner.state();
        let conversation = entry(&mut state, &slot.key, agent);
        may_take_mode(conversation, agent, &session.id, &input.mode)?;
        let switches_live = agent.adapter().sets_mode_live() && conversation.process.is_some();
        crate::share::skip::host_picked_mode(inner, &mut state, &slot.key, &input.mode, switches_live);
        let conversation = entry(&mut state, &slot.key, agent);
        conversation.error = None;
        conversation.mode_before = slot.agent.mode.clone();
        if agent.adapter().sets_mode_live() {
            let stdin = conversation.process.as_ref().map(|p| Arc::clone(&p.stdin));
            (stdin.zip(conversation.driver.as_mut().map(|d| d.set_mode(&input.mode))), (None, false))
        } else {
            let taken = conversation.take_process_between_turns();
            // Without a process the unsent messages may not be read in yet, and to keep none would delete them.
            if taken.0.is_some() {
                unsent::keep(inner, &state, &slot.key);
            }
            (None, taken)
        }
    };
    let ended = stopped.is_some();
    stop_process(stopped);
    if ended {
        changing(inner);
    }
    let mode = input.mode.clone();
    agent_rows::change(inner, &slot.key.session, &slot.key.agent, move |row| row.mode = Some(mode))?;
    if let Some((stdin, records)) = live {
        for record in &records {
            stdin.write(record)?;
        }
    }
    show_new_setting(inner, &slot.key, agent, ended, items_changed, &starting)
}

fn changing(inner: &Inner) {
    if let Some(hook) = &inner.options.agent_start_hook {
        hook(crate::AgentStartStep::Changing);
    }
}

/// Tells the view about a new mode, model or effort. When the change `ended` the agent's process, prompts that wait in the queue start it
/// again: only a running one takes them (`queue::deliver_next`).
fn show_new_setting(inner: &Arc<Inner>, key: &ConvKey, agent: Agent, ended: bool, items_changed: bool, starting: &Starting) -> Result<ConversationView, RpcError> {
    let mut state = inner.state();
    if items_changed {
        publish_restarted(&mut state, key);
    }
    if ended && queue::goes_on(&state, key) {
        drop(state);
        let started = start_process(inner, key, starting);
        end_unless_ready(inner, key);
        state = inner.state();
        if let Err(e) = started {
            note_failed_start(&mut state, key, e);
        }
    }
    publish_changed(&mut state, key);
    view_of(&state, key, agent.as_str(), false)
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
    let (starting, slot, agent) = to_change(inner, &input.session, input.terminal.as_deref())?;
    let session = &slot.session;
    let (model, effort) = (input.model.as_deref(), input.effort.as_deref());
    let settings = settings_of(&slot.agent);
    let (stdin, stopped, items_changed, records, effort_prop) = {
        let mut state = inner.state();
        let conversation = entry(&mut state, &slot.key, agent);
        let current = settings.model.or(conversation.seen_model.as_deref());
        check_choice(agent, &conversation.models, current, model, effort)?;
        // claude takes an effort only at launch, so a changed one needs a new process. The relaunch has the model too.
        let restart = agent.adapter().effort_needs_restart() && effort.is_some_and(|e| settings.effort.or(conversation.seen_effort.as_deref()) != Some(e)) && conversation.process.is_some();
        if restart {
            replay_conflict(conversation, &session.id, "change the effort again")?;
        }
        if restart && conversation.turn_runs() {
            return Err(RpcError::new(ErrorKind::Conflict, format!("the agent of session {} is working", session.id)).hint("change the effort when its turn ends"));
        }
        if restart {
            stop_hook_conflict(conversation, &session.id, "a new effort", "change the effort after the hook answers")?;
        }
        conversation.error = None;
        let (stopped, items_changed) = if restart { conversation.take_process_between_turns() } else { (None, false) };
        let stdin = conversation.process.as_ref().map(|p| Arc::clone(&p.stdin));
        let records = conversation.driver.as_mut().map(|d| d.choose(model, effort)).unwrap_or_default();
        // A new model may not take the effort the session had; the agent would refuse or clamp it.
        let keeps = |level: &str| model.and_then(|m| conversation.models.iter().find(|c| c.value == m)).is_none_or(|c| c.efforts.iter().any(|e| e == level));
        let effort_prop = match (effort, settings.effort) {
            (Some(effort), _) => Some(Some(effort.to_owned())),
            (None, Some(old)) if !keeps(old) => Some(None),
            _ => None,
        };
        if restart {
            unsent::keep(inner, &state, &slot.key);
        }
        (stdin, stopped, items_changed, records, effort_prop)
    };
    let ended = stopped.is_some();
    stop_process(stopped);
    if ended {
        changing(inner);
    }
    let (model_value, effort_value) = (model.map(str::to_owned), effort_prop);
    agent_rows::change(inner, &slot.key.session, &slot.key.agent, move |row| {
        if let Some(model) = model_value {
            row.model = Some(model);
        }
        if let Some(effort) = effort_value {
            row.effort = effort;
        }
    })?;
    if let Some(stdin) = stdin {
        for record in &records {
            stdin.write(record)?;
        }
    }
    show_new_setting(inner, &slot.key, agent, ended, items_changed, &starting)
}

/// The running process's stdin, starting the process when none runs.
fn ensure_process(inner: &Arc<Inner>, slot: &Slot) -> Result<Input, RpcError> {
    let key = &slot.key;
    let running = || inner.state().conversations.by_key.get(key).and_then(|c| c.process.as_ref().map(|p| Arc::clone(&p.stdin)));
    if let Some(stdin) = running() {
        return Ok(stdin);
    }
    let starting = hold_start(inner, key);
    if let Some(stdin) = running() {
        return Ok(stdin);
    }
    start_process(inner, key, &starting)
}

/// Keeps every other caller from starting agent `key` until the guard drops. Not under the state lock: a start needs that lock to end.
fn hold_start<'a>(inner: &'a Inner, key: &ConvKey) -> Starting<'a> {
    if let Some(hook) = &inner.options.agent_start_hook {
        hook(crate::AgentStartStep::Wanted);
    }
    inner.conversation_starts.begin(key)
}

/// Says that the caller is about to start `agents` in terminals (`Starts::plan`).
pub(crate) fn plan_starts<'a>(inner: &'a Inner, agents: &[AgentRecord]) -> Planned<'a> {
    inner.conversation_starts.plan(agents.iter().filter(|row| !agent_rows::in_conversation(row)).map(|row| ConvKey::new(&row.session, &row.name)).collect())
}

/// Where a call that starts agent `agent` begins (`Starts::since`).
pub(crate) fn since(inner: &Inner, session: &str, agent: &str) -> Since {
    inner.conversation_starts.since(&ConvKey::new(session, agent))
}

/// As `since`, for a call that starts what a session has, whichever agents that are.
pub(crate) fn session_since(inner: &Inner, session: &str) -> Since {
    since(inner, session, "")
}

/// Tells every call that knew agent `before` until now that it was ended, for an open that brings it back.
pub(crate) fn end_agent_starts(inner: &Inner, before: &AgentRecord) {
    let key = ConvKey::new(&before.session, &before.name);
    if before.state == sessions::AgentState::Running {
        inner.conversation_starts.end_agent_unless_launch(&key);
    } else {
        inner.conversation_starts.end_agent(&key);
    }
}

/// Whether something ended the agent or its session after `since`. A call that was ended takes nothing back: a later one may own it by now.
pub(crate) fn ended_since(inner: &Inner, session: &str, agent: &str, since: Since) -> bool {
    inner.conversation_starts.ended(&ConvKey::new(session, agent), since)
}

pub(crate) fn session_ended_since(inner: &Inner, session: &str, since: Since) -> bool {
    ended_since(inner, session, "", since)
}

/// As `hold_start`, for a caller that asks core for the agent's terminal, or moves the agent out of it. What ends the agent does not wait
/// for this caller, which then looks at `Starting::ended` and `Starting::finish`. It fails when the agent ended after `since`.
pub(crate) fn hold_launch<'a>(inner: &'a Inner, session: &str, agent: &str, since: Since) -> Result<Starting<'a>, RpcError> {
    if let Some(hook) = &inner.options.agent_start_hook {
        hook(crate::AgentStartStep::Wanted);
    }
    let starting = inner.conversation_starts.begin_launch(&ConvKey::new(session, agent), since);
    if starting.ended() { Err(crate::agent_launches::ended_meanwhile()) } else { Ok(starting) }
}

/// The start of `agent`. None while a launch has it: the agent is on its way to a terminal, or out of one.
pub(crate) fn hold_unless_launch<'a>(inner: &'a Inner, session: &str, agent: &str) -> Option<Starting<'a>> {
    inner.conversation_starts.begin_unless_launch(&ConvKey::new(session, agent))
}

/// Whether agent `agent` is on its way to a terminal, or out of one (`Starts::launches`).
pub(crate) fn launches(inner: &Inner, session: &str, agent: &str) -> bool {
    inner.conversation_starts.launches(&ConvKey::new(session, agent))
}

/// Tells the launches of `session` that their agents ended, and waits for the other starts, which are short.
pub(crate) fn end_starts(inner: &Inner, session: &str) {
    if let Some(hook) = &inner.options.agent_start_hook {
        hook(crate::AgentStartStep::Wanted);
    }
    inner.conversation_starts.end_session(session);
    inner.conversation_starts.settle_short(session);
}

/// Waits until no agent of `session` starts or changes, also as long as core takes. Not from a caller that holds the start of one.
pub(crate) fn settle_starts(inner: &Inner, session: &str) {
    if let Some(hook) = &inner.options.agent_start_hook {
        hook(crate::AgentStartStep::Wanted);
    }
    inner.conversation_starts.settle(session);
}

/// Starts the agent of a conversation that has no process, for the caller that holds its start. It reads the agent itself: since the
/// caller read it, the agent may have got a new setting, gone to its terminal or closed, or its session may have stopped.
fn start_process(inner: &Arc<Inner>, key: &ConvKey, _starting: &Starting) -> Result<Input, RpcError> {
    if let Some(hook) = &inner.options.agent_start_hook {
        hook(crate::AgentStartStep::Launching);
    }
    host::wait_for_ends(inner, key)?;
    let session = resolve(&inner.state(), &key.session)?;
    if !matches!(session.state, SessionState::Active | SessionState::Creating) {
        return Err(agent_sessions::wrong_state(&session));
    }
    let slot = &slot(inner, &session, Some(&key.agent))?;
    let agent = in_view(slot)?;
    let (session, command) = (&slot.session, slot.command.as_str());
    crate::agent_trust::trust_for_claude(inner, slot.identity.as_ref(), std::path::Path::new(&session.path));
    let settings = launch_settings(inner, key, &slot.agent);
    let in_skip_mode = settings.mode.is_some() && settings.mode == agent.adapter().skip_mode();
    // Before `launch`, which may give the slot a new conversation id: the mark is of the transcript the view read.
    let history = history_mark(inner, slot, agent);
    let (line, mut driver) = agent.adapter().launch(inner, slot, &settings)?;
    let host_line = matches!(agent, Agent::Codex).then(|| line.clone());
    let line = crate::agent_wrappers::launch(inner, slot.identity.as_ref(), Path::new(&session.path), &line, crate::agent_wrappers::Io::Pipes)?;
    let opening = driver.start();
    tracing::info!(
        session = %session.id,
        terminal = %key.agent,
        program = %slot.program(),
        conversation = slot.conversation().unwrap_or("-"),
        view = "conversation",
        "agent launched"
    );
    let argv = agent_sessions::command_argv(&agent_sessions::login_shell(), &line);
    let name = slot.agent_name();
    // The token is of this start: a process that began earlier holds one that no longer verifies.
    let token = agent_sessions::issue_agent_token(inner, &session.id, name)
        .map_err(|e| tracing::warn!(session = %session.id, agent = %name, error = %e.message, "cannot give the agent its own token; it starts without one"))
        .ok();
    let replaces = inner.state().conversations.by_key.get(key).and_then(|c| c.replaces.clone());
    let prepare = |cmd: &mut Command| {
        cmd.current_dir(&session.path);
        cmd.envs(agent_env(inner, session, Some(name)));
        cmd.envs(token.as_ref().map(|token| ("KTRLR_TOKEN", token.as_str())));
        cmd.envs(crate::plugin_bindings::session_env(inner, session));
    };
    // Off the lock, before the process exists: the verdict is there when the first message can arrive.
    let host_launch = host_line.map(|command| codex_host_launch(inner, slot.identity.as_ref(), command, session, name));
    let host_check = host_launch.as_ref().map(|launch| codex_host_check(inner, launch));
    let cannot_start = |e: std::io::Error| RpcError::new(ErrorKind::Unavailable, format!("cannot start {}: {e}", program(command)));
    let generation = GENERATION.fetch_add(1, Ordering::Relaxed);
    let (stdin, process, reader): (Input, Process, Box<dyn FnOnce() + Send>) = if host::hosts(agent) {
        let started = host::start(inner, key, agent, &argv, history, replaces, prepare).map_err(cannot_start)?;
        let stdin: Input = Arc::new(started.stdin);
        let (reader, reader_key, pid, link) = (Arc::clone(inner), key.clone(), started.pid, started.link);
        let process = Process { stdin: Arc::clone(&stdin), child: None, pid, generation, run: link.run(), host: Some(link.clone()) };
        (stdin, process, Box::new(move || host::tail(&reader, &reader_key, generation, &link, pid, None)))
    } else {
        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        prepare(&mut cmd);
        group::own_group(&mut cmd);
        let mut child = spawn::spawn(&mut cmd).map_err(cannot_start)?;
        let pid = child.id();
        inner.conversation_groups.add(pid);
        let pipe = Pipe::new(child.stdin.take().expect("stdin is piped")).map_err(cannot_start)?;
        let stdin: Input = Arc::new(AgentInput::new(pipe, None, false, inner.options.agent_patience.input()).map_err(cannot_start)?);
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        let child = Arc::new(Mutex::new(child));
        let tail = Arc::new(Mutex::new(String::new()));
        {
            let tail = Arc::clone(&tail);
            std::thread::Builder::new().name("conversation-stderr".into()).spawn(move || read_stderr(stderr, &tail)).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))?;
        }
        let process = Process { stdin: Arc::clone(&stdin), child: Some(Arc::clone(&child)), pid, generation, run: sessions::new_uuid(), host: None };
        let (reader, reader_key) = (Arc::clone(inner), key.clone());
        (stdin, process, Box::new(move || read_stdout(&reader, &reader_key, generation, stdout, &child, &tail)))
    };
    {
        let mut state = inner.state();
        let conversation = entry(&mut state, key, agent);
        conversation.process = Some(process);
        conversation.driver = Some(driver);
        conversation.status = ConversationStatus::Starting;
        conversation.reported_mode = None;
        conversation.approval = None;
        conversation.host_launch = host_launch;
        conversation.host_check = host_check;
        conversation.between_conversations = false;
        conversation.leaving = Leaving::default();
        conversation.commands_stale = true;
        conversation.asking.clear();
        conversation.replaying = false;
        conversation.refresh_activity();
        if !in_skip_mode {
            crate::share::skip::launched_in_own_mode(inner, &mut state, key);
        }
    }
    start_host_probe(inner, key);
    for record in &opening {
        stdin.push(record, None);
    }
    std::thread::Builder::new().name("conversation".into()).spawn(reader).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))?;
    Ok(stdin)
}

/// The conversation id the slot's transcript has now and that file's length, for a hosted agent's reattach. No length
/// for an agent whose process answers its history (codex): the replay of its log brings that back.
fn history_mark(inner: &Inner, slot: &Slot, agent: Agent) -> (Option<String>, u64) {
    let Some(id) = slot.conversation().map(str::to_owned) else { return (None, 0) };
    if agent.adapter().history_from_process() {
        return (Some(id), 0);
    }
    let len = agent.adapter().store(inner).and_then(|store| store.file(&slot.session.path, &id)).and_then(|file| std::fs::metadata(file).ok()).map_or(0, |m| m.len());
    (Some(id), len)
}

/// Before an idle send to a hosted agent whose fold is at rest, moves where a later reattach starts its replay up to
/// here (`host::Link::compact`), so a long-lived agent's restart does not replay its whole log. At a send, not at the
/// turn's end: by now the agent has written the last turn to its transcript, which the reattach reads up to here. Not while
/// the agent may be leaving its conversation: the replay would start after what says so.
fn compact(inner: &Arc<Inner>, slot: &Slot, agent: Agent, conversation: &Conversation) {
    let at_rest = conversation.status == ConversationStatus::Idle
        && !conversation.unsettled()
        && conversation.driver.as_ref().is_some_and(|d| d.at_rest())
        && !pi::background::at_work(&conversation.transcript)
        && !pi::shells::at_work(&conversation.transcript);
    // The note of a `!command` row sits where the command started, and the agent's transcript has the run only once a message carried it
    // there: a replay start moved past a running or unsent run would drop its row.
    let runs_wait = conversation.shell.is_some() || !conversation.pending_shell.is_empty();
    let Some(link) = conversation.process.as_ref().and_then(|p| p.host.as_ref()).filter(|_| at_rest && !runs_wait) else { return };
    let kept = host::Kept {
        models: conversation.models.clone(),
        commands: conversation.commands.clone(),
        modes: conversation.modes.clone(),
        seen_model: conversation.seen_model.clone(),
        seen_effort: conversation.seen_effort.clone(),
        context_used: conversation.context_used,
        context_window: conversation.context_window,
        statuses: conversation.statuses.clone(),
        widgets: conversation.widgets.clone(),
        times: run_times(&conversation.transcript.items),
        background: pi::background::kept(&conversation.transcript),
        transcripts: conversation.transcript.runs.sources().clone(),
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
    let slot = slot(inner, &session, meta.terminal.as_deref()).map_err(|e| e.message)?;
    if meta.terminal.as_deref().is_some_and(|name| name != slot.key.agent) {
        return Err("the conversation's agent changed".to_owned());
    }
    let driver = agent.adapter().reattach_fold(inner, &slot, &launch_settings(inner, &slot.key, &slot.agent)).map_err(|e| e.message)?;
    let generation = GENERATION.fetch_add(1, Ordering::Relaxed);
    unsent::bring_back(inner, &slot.key, agent);
    turn_changes::bring_back(inner, &slot.key, agent);
    let stdin: Input = Arc::new(found.stdin);
    let input = Arc::clone(&stdin);
    let mend = found.torn.then(|| stdin.mend());
    let mut times = BTreeMap::new();
    let mut background = Vec::new();
    let mut transcripts = pi::background::Sources::new();
    {
        let mut state = inner.state();
        let conversation = entry(&mut state, &slot.key, agent);
        conversation.process = Some(Process { stdin, child: None, pid: meta.pid, generation, run: found.link.run(), host: Some(found.link.clone()) });
        conversation.driver = Some(driver);
        conversation.status = ConversationStatus::Starting;
        conversation.reported_mode = None;
        conversation.approval = None;
        conversation.host_launch = None;
        conversation.host_check = None;
        conversation.asking.clear();
        // The view finds it loaded: the history and the replay below fill it, and a second process never starts.
        conversation.loaded = true;
        conversation.history_read = true;
        conversation.replaying = true;
        conversation.replay_clock = ReplayClock { dated: agent.adapter().dates_records(), ..ReplayClock::default() };
        if let Some(kept) = host::read_kept(&found.link.dir).filter(|_| meta.replay_from > 0) {
            conversation.models = kept.models;
            conversation.commands = kept.commands;
            conversation.modes = kept.modes;
            conversation.seen_model = kept.seen_model;
            conversation.seen_effort = kept.seen_effort;
            conversation.context_used = kept.context_used;
            conversation.context_window = kept.context_window;
            conversation.statuses = kept.statuses;
            conversation.widgets = kept.widgets;
            times = kept.times;
            background = kept.background;
            transcripts = kept.transcripts;
        }
    }
    let mended = slot.key.clone();
    let (reader, (pid, link, replay_to)) = (Arc::clone(inner), (meta.pid, found.link.clone(), found.replay_to));
    let held = (slot.conversation() == meta.history_id.as_deref()).then_some(meta.history_len);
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
            pi::background::restore(&mut transcript, background, transcripts);
            for item in &mut transcript.items {
                adapter::set_tool_kind(agent.adapter(), item);
                restore_times(item, &times);
            }
            if let Some(conversation) = reader.state().conversations.by_key.get_mut(&slot.key).filter(|c| c.process.as_ref().is_some_and(|p| p.generation == generation)) {
                conversation.transcript = transcript;
                conversation.transcript.keep_images(&conversation.not_sent);
            }
            host::tail(&reader, &slot.key, generation, &link, pid, Some(replay_to));
        })
        .map_err(|e| e.to_string())?;
    if let Some(mend) = mend {
        let inner = Arc::clone(inner);
        std::thread::Builder::new().name("conversation-mend".into()).spawn(move || end_if_deaf(&inner, &mended, generation, &mend, &input)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// An agent taken over with the start of a record in its pipe reads that line's end, or it is as stuck as it was under
/// the last daemon: then its process ends, unless a turn runs that could be lost.
fn end_if_deaf(inner: &Arc<Inner>, key: &ConvKey, generation: u64, mend: &Ticket, input: &Input) {
    let deaf = mend.wait(input.limits()) == Err(Undelivered::Stalled);
    let idle = || inner.state().conversations.by_key.get(key).is_some_and(|c| !c.turn_runs());
    if deaf && !inner.stopping.load(Ordering::SeqCst) && idle() {
        end_agent(inner, key, generation, "The agent stopped reading messages, so Ktrlr ended it. Your next message starts it where it left off.");
    }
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
        dropped += usize::from(!apply_line(inner, key, generation, line.as_bytes(), || {}));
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
/// `committed` runs under the state lock, once the line's transcript change is made. A hosted agent's reader stores how far
/// it has applied there, so a send that notes its place in the log under the same lock never sees the two out of step.
fn apply_line(inner: &Arc<Inner>, key: &ConvKey, generation: u64, line: &[u8], committed: impl FnOnce()) -> bool {
    match serde_json::from_slice::<Value>(line) {
        Ok(record) => {
            apply(inner, key, generation, &record, committed);
            true
        }
        Err(_) => {
            committed();
            line.trim_ascii().is_empty()
        }
    }
}

/// The process of generation `generation` ended; `tail` is the end of what it wrote on stderr.
fn process_ended(inner: &Arc<Inner>, key: &ConvKey, generation: u64, failed: bool, tail: &str) {
    let mut state = inner.state();
    let Some(conversation) = state.conversations.by_key.get_mut(key).filter(|c| c.process.as_ref().is_some_and(|p| p.generation == generation)) else { return };
    if let Some(process) = conversation.take_process() {
        // A send can still hold the input, and a FIFO does not notice that its reader is gone.
        process.stdin.close();
    }
    conversation.asking.clear();
    // A client holds the cut-off rows as they were and may hold one this drops: it takes the whole list again.
    let (was, changed) = conversation.end_with_process();
    if failed {
        tracing::warn!(session = %key.session, terminal = %key.agent, output = %tail.lines().next().unwrap_or_default(), "a conversation view agent process ended with an error");
    }
    if failed && was != ConversationStatus::Idle {
        conversation.error = Some(if tail.is_empty() { "the agent's process ended".to_owned() } else { tail.to_owned() });
    }
    unsent::keep(inner, &state, key);
    turn_changes::settle(inner, &mut state, key);
    if changed {
        publish_restarted(&mut state, key);
    }
    publish_changed(&mut state, key);
}

/// Puts back an item a replay's log does not hold (`host::Link::note`). A person's message starts a turn, as its send did.
fn restore_item(inner: &Arc<Inner>, key: &ConvKey, generation: u64, item: &Item, draft: Option<&Draft>) {
    let mut state = inner.state();
    let Some(conversation) = state.conversations.by_key.get_mut(key).filter(|c| c.process.as_ref().is_some_and(|p| p.generation == generation)) else { return };
    if conversation.not_sent.iter().any(|unsent| unsent.id == item.id) {
        return;
    }
    if let Some(draft) = draft {
        conversation.sent_to_leave(&item.id, &draft.text);
        let mut began = !in_turn(conversation.status) || conversation.turn_started_at.is_none();
        // The turn is this message's, and not that of one the person sent during the replay.
        for held in conversation.pending.iter_mut().filter(|p| matches!(p.way, Way::Held)) {
            began |= std::mem::take(&mut held.began);
        }
        conversation.pending.push(Pending { id: item.id.clone(), began, draft: draft.clone(), runs: Vec::new(), way: Way::Replayed });
    }
    conversation.transcript.entry(&item.id, || item.clone());
    if item.id.starts_with(shell::ROW) {
        conversation.transcript.put_before_later(&item.id);
    }
    conversation.transcript.keep_images(std::slice::from_ref(item));
    if let Some(at) = item.started_at {
        conversation.replay_clock.newest = conversation.replay_clock.newest.max(at);
    }
    if item.kind == ItemKind::User {
        if !matches!(conversation.status, ConversationStatus::Working | ConversationStatus::Blocked) || conversation.turn_started_at.is_none() {
            conversation.turn_started_at = item.started_at;
        }
        conversation.status = ConversationStatus::Working;
        conversation.error = None;
    }
}

/// Replays that message `id` went to the agent whole, with `record`.
fn message_arrived(inner: &Arc<Inner>, key: &ConvKey, generation: u64, id: &str, record: Option<&Value>) {
    let mut state = inner.state();
    let Some(conversation) = state.conversations.by_key.get_mut(key).filter(|c| c.process.as_ref().is_some_and(|p| p.generation == generation)) else { return };
    // Its record completes every message held before it too, but not one that the person sent to this daemon during the replay.
    if let Some(at) = conversation.pending.iter().position(|p| p.id == id) {
        conversation.pending[..=at].iter_mut().filter(|p| !matches!(p.way, Way::Held)).for_each(|p| p.way = Way::Arrived);
        if let Some(text) = conversation.driver.as_ref().zip(record).and_then(|(driver, record)| driver.message_text(record)) {
            let draft = conversation.pending[at].draft.clone();
            conversation.unread.push(Unread { id: id.to_owned(), verbatim: draft.text.starts_with(KEEP_PLAIN), draft, runs: Vec::new(), text });
        }
    }
}

/// Replays that an earlier daemon sent `record` for no message of the person's.
fn went_again(inner: &Arc<Inner>, key: &ConvKey, generation: u64, record: &Value) {
    let mut state = inner.state();
    let conversation = state.conversations.by_key.get_mut(key).filter(|c| c.process.as_ref().is_some_and(|p| p.generation == generation));
    if let Some(driver) = conversation.and_then(|c| c.driver.as_mut()) {
        driver.went_again(record);
    }
}

/// Replays that the row `id` moved to the end.
fn row_last(inner: &Arc<Inner>, key: &ConvKey, generation: u64, id: &str) {
    let mut state = inner.state();
    let Some(conversation) = state.conversations.by_key.get_mut(key).filter(|c| c.process.as_ref().is_some_and(|p| p.generation == generation)) else { return };
    let (row, _) = conversation.transcript.take_waiting(|item| item.id == id);
    conversation.transcript.put_last(row);
}

/// Replays that message `id` was given back as not sent: it is the person's again, and began no turn.
fn message_gone(inner: &Arc<Inner>, key: &ConvKey, generation: u64, id: &str) {
    let mut state = inner.state();
    let Some(conversation) = state.conversations.by_key.get_mut(key) else { return };
    // Before the look at the process: `caught_up` puts these back also when the agent was taken during the replay.
    conversation.handed_back.retain(|back| back.message.id != id);
    if conversation.process.as_ref().is_none_or(|p| p.generation != generation) {
        return;
    }
    let began = conversation.pending.iter().any(|p| p.id == id && p.began);
    conversation.leaving.lost(id);
    conversation.pending.retain(|p| p.id != id);
    conversation.unread.retain(|unread| unread.id != id);
    conversation.transcript.retain(|item| item.id != id);
    if began && in_turn(conversation.status) {
        conversation.status = conversation.after_turn();
        conversation.end_turn();
        turn_changes::drop_open(conversation);
        turn_changes::keep(inner, &state, key);
    }
}

/// Keeps for a later replay that the messages `ids` are the person's again.
fn note_gone(state: &State, key: &ConvKey, ids: &[String]) {
    if let Some(link) = state.conversations.by_key.get(key).and_then(|c| c.process.as_ref()).and_then(|p| p.host.as_ref()) {
        ids.iter().for_each(|id| link.note_gone(id));
    }
}

/// Replays when an earlier daemon applied the next record. `unseen`: no later record has such a time, and the agent last wrote then.
fn replay_time(inner: &Arc<Inner>, key: &ConvKey, generation: u64, time: Option<u64>, unseen: Option<u64>) {
    let mut state = inner.state();
    let Some(conversation) = state.conversations.by_key.get_mut(key).filter(|c| c.process.as_ref().is_some_and(|p| p.generation == generation)) else { return };
    conversation.replay_clock.noted = time;
    conversation.replay_clock.last_write = unseen;
}

/// Before a replay, see `Fold::opened_new`.
fn opened_new(inner: &Arc<Inner>, key: &ConvKey, generation: u64) {
    let mut state = inner.state();
    let conversation = state.conversations.by_key.get_mut(key).filter(|c| c.process.as_ref().is_some_and(|p| p.generation == generation));
    if let Some(driver) = conversation.and_then(|c| c.driver.as_mut()) {
        driver.opened_new();
    }
}

/// Replays a record an earlier daemon sent the agent (`host::Link::note_sent`): the fold takes back what it set up, and
/// an approval it answered is no longer open.
fn replay_sent(inner: &Arc<Inner>, key: &ConvKey, generation: u64, record: &Value) {
    let mut state = inner.state();
    let Some(conversation) = state.conversations.by_key.get_mut(key).filter(|c| c.process.as_ref().is_some_and(|p| p.generation == generation)) else { return };
    conversation.follow_sent(record);
}

/// A reattached conversation replayed what its agent said while no daemon read it: the view gets all of it at once. When a
/// switch or a stop took the agent during the replay, only the messages it handed back are left to put in the queue.
///
/// The earlier daemon can have gone between two steps of the agent's handshake (codex, ACP), and the agent waits for the next one
/// forever. So a request the replay made goes out now, unless `sent` has it.
fn caught_up(inner: &Arc<Inner>, key: &ConvKey, generation: u64, sent: &host::SentBefore) {
    // The agent can edit as soon as it has a held message, and the snapshot from its send can be gone: the end of an earlier turn in the
    // replay used it up, or it goes below with a message that the agent never got, whose turn still reads as running here.
    let (holds, lost_a_turn) = inner
        .state()
        .conversations
        .by_key
        .get(key)
        .filter(|c| c.process.as_ref().is_some_and(|p| p.generation == generation))
        .map_or((false, false), |c| (c.pending.iter().any(|p| matches!(p.way, Way::Held)), c.pending.iter().any(|p| p.began && matches!(p.way, Way::Replayed))));
    let from = match (holds, lost_a_turn) {
        (false, _) => None,
        (true, false) => turn_changes::before_send(inner, key),
        (true, true) => turn_changes::now(inner, key),
    };
    let mut state = inner.state();
    let Some(conversation) = state.conversations.by_key.get_mut(key) else { return };
    if conversation.process.as_ref().is_none_or(|p| p.generation != generation) {
        let handed_back = std::mem::take(&mut conversation.handed_back);
        if !queue::put_back(inner, &mut state, key, handed_back).is_empty() {
            publish_restarted(&mut state, key);
            publish_changed(&mut state, key);
        }
        return;
    }
    conversation.replaying = false;
    conversation.unsent.clear();
    conversation.expire(now_ms());
    let expiries = !conversation.expiries.is_empty();
    // What the last daemon was still sending when it stopped: the agent has none of it, or a torn line.
    let lost: Vec<String> = conversation.pending.iter().filter(|p| matches!(p.way, Way::Replayed)).map(|p| p.id.clone()).collect();
    if !lost.is_empty() {
        let began = conversation.pending.iter().any(|p| p.began && matches!(p.way, Way::Replayed));
        conversation.give_back(CUT_BY_RESTART, |p| matches!(p.way, Way::Replayed));
        if began && in_turn(conversation.status) {
            conversation.status = conversation.after_turn();
            conversation.end_turn();
            turn_changes::drop_open(conversation);
        }
        if let Some(link) = conversation.process.as_ref().and_then(|p| p.host.as_ref()) {
            lost.iter().for_each(|id| link.note_gone(id));
        }
    }
    conversation.mark_subagents(conversation.calls_with_subagents());
    let was_stopped = conversation.stop_waits.take() == Some(generation);
    let begins = |p: &Pending| matches!(p.way, Way::Held) && p.began;
    let begins_one = conversation.pending.iter().any(begins);
    let turn_runs = conversation.turn_runs() && !begins_one;
    // Also a question that no turn asked, which a stop closes.
    let stops = was_stopped && in_turn(conversation.status) && !begins_one;
    let cannot_steer = |driver: &mut Box<dyn adapter::Fold>| driver.steer() == ktrlr_ops::agent::conversation::Steer::AfterTurn && driver.drop_held();
    if turn_runs && conversation.driver.as_mut().is_some_and(cannot_steer) {
        let held = conversation.take_held();
        // A message from before the stop is in the queue already. Without a stop, what is there was sent after these.
        let queued = if was_stopped { queue::put_back(inner, &mut state, key, held) } else { queue::put_back_first(inner, &mut state, key, held) };
        note_gone(&state, key, &queued);
    }
    let conversation = state.conversations.by_key.get_mut(key).expect("it was there above");
    // An earlier turn that ended between two sends in the replay left both with the fold.
    if !turn_runs && let Some(driver) = conversation.driver.as_mut().filter(|driver| driver.steer() == ktrlr_ops::agent::conversation::Steer::AfterTurn) {
        driver.keep_first_held();
        let later = conversation.take_held_after(1);
        let queued = if was_stopped { queue::put_back(inner, &mut state, key, later) } else { queue::put_back_first(inner, &mut state, key, later) };
        note_gone(&state, key, &queued);
    }
    let conversation = state.conversations.by_key.get_mut(key).expect("it was there above");
    let mut began_at = None;
    let mut queue_goes_on = false;
    // The stop is not for the turn that a held message begins, only for what the agent asked outside of one.
    if was_stopped && begins_one && !sent.loads_again() {
        for (request, asked) in conversation.asking.clone() {
            let Some(refusal) = conversation.driver.as_ref().map(|driver| driver.answer(&request, &asked, false, None, None, None)) else { break };
            if let Some(process) = &conversation.process {
                process.stdin.push(&refusal, None);
            }
            conversation.follow_sent(&refusal);
        }
    }
    if let (true, Some(driver), false) = (conversation.process.is_some(), &mut conversation.driver, sent.loads_again()) {
        let opening = if sent.nothing() { driver.start() } else { Vec::new() };
        let owed = std::mem::take(&mut conversation.replay_requests).into_iter().filter(|(at, request)| !sent.has(*at, request)).map(|(_, request)| request);
        // Before the messages from after the stop, which it must not take along.
        let interrupt = if stops { driver.interrupt() } else { Vec::new() };
        let records: Vec<Value> = opening.into_iter().chain(sent.again.clone()).chain(owed).chain(driver.caught_up()).collect();
        if stops {
            let taken = conversation.process.as_ref().and_then(|process| interrupt.iter().map(|record| process.stdin.push(record, None)).last());
            if let Err(e) = watch_stop(inner, key, conversation, generation, taken) {
                tracing::warn!(conversation = %key.address(), "cannot see the stop through: {e}");
            }
        }
        // The replay can end an earlier turn after the person sent these. An idle conversation would let the queue go on top of them.
        if !in_turn(conversation.status)
            && let Some(first) = conversation.pending.iter_mut().find(|p| matches!(p.way, Way::Held))
        {
            first.began = true;
            conversation.unbegun = false;
            conversation.turn_started_at = Some(now_ms());
            conversation.status = ConversationStatus::Working;
        }
        began_at = conversation.turn_started_at.filter(|_| conversation.pending.iter().any(begins));
        queue_goes_on = conversation.pending.iter().any(|p| begins(p) && !crate::late_answers::is_late_answer(&p.draft.text));
        // They go out now, after all that the replay brought back.
        let held = conversation.pending.iter().filter(|p| matches!(p.way, Way::Held));
        let rows: HashSet<String> = held.flat_map(|p| p.runs.iter().map(|run| run.row.clone()).chain([p.id.clone()])).collect();
        let (waiting, _) = conversation.transcript.take_waiting(|item| rows.contains(&item.id));
        if let Some(link) = conversation.process.as_ref().and_then(|p| p.host.as_ref()) {
            waiting.iter().for_each(|item| link.note_last(&item.id));
        }
        conversation.transcript.put_last(waiting);
        keep_on_record(inner, key, conversation);
        push_released(inner, key, conversation, records);
        let refused = conversation.driver.as_mut().map(|driver| driver.take_refused()).unwrap_or_default();
        let refused = conversation.take_refused(refused);
        conversation.handed_back.extend(refused);
    }
    keep_on_record(inner, key, conversation);
    conversation.refresh_activity();
    let handed_back = std::mem::take(&mut conversation.handed_back);
    let gone = queue::put_back(inner, &mut state, key, handed_back);
    note_gone(&state, key, &gone);
    if queue_goes_on {
        queue::set_stopped(&mut state, key, false);
    }
    if let Some(at) = began_at {
        turn_changes::begin_held(inner, &mut state, key, from, at);
    }
    if !lost.is_empty() {
        unsent::keep(inner, &state, key);
        turn_changes::keep(inner, &state, key);
    }
    publish_restarted(&mut state, key);
    publish_changed(&mut state, key);
    drop(state);
    if expiries {
        watch_expiries(inner, key, generation);
    }
    watch_background_runs(inner, key);
    if sent.loads_again() {
        return start_over(inner, key, generation);
    }
    // An idle agent says nothing more, so no record would run a switch that waited for the replay.
    if mode_switch::due(inner, key) {
        mode_switch::at_turn_end(inner, key);
    }
    queue::deliver_next(inner, key);
}

/// Replaces the process of generation `generation`, which may or may not have the `session/load` an earlier daemon was sending. An agent
/// that gets a second one can mix both replays of its history, and nothing in them tells which is which. No message has reached it, and those
/// that wait for it go first in the queue, so the new process gets them.
fn start_over(inner: &Arc<Inner>, key: &ConvKey, generation: u64) {
    let starting = hold_start(inner, key);
    let taken = {
        let mut state = inner.state();
        let is_current = |c: &&mut Conversation| c.process.as_ref().is_some_and(|p| p.generation == generation);
        let Some(conversation) = state.conversations.by_key.get_mut(key).filter(is_current) else { return };
        let held = conversation.take_held();
        if !held.is_empty() {
            queue::set_stopped(&mut state, key, false);
        }
        requeue_held(inner, &mut state, key, held);
        let taken = state.conversations.by_key.get_mut(key).and_then(|conversation| conversation.take_process_between_turns().0);
        unsent::keep(inner, &state, key);
        taken
    };
    tracing::info!(conversation = %key.address(), "the last daemon stopped while it asked the agent for its conversation; starting the agent again");
    stop_process(taken);
    let started = start_process(inner, key, &starting);
    end_unless_ready(inner, key);
    let mut state = inner.state();
    if let Err(e) = started {
        note_failed_start(&mut state, key, e);
    }
    publish_restarted(&mut state, key);
    publish_changed(&mut state, key);
}

/// Puts messages that never reached the agent first in the queue. The turn one of them began is none.
fn requeue_held(inner: &Arc<Inner>, state: &mut State, key: &ConvKey, held: Vec<HandedBack>) {
    if let Some(conversation) = state.conversations.by_key.get_mut(key).filter(|c| c.unbegun) {
        turn_changes::drop_open(conversation);
        turn_changes::keep(inner, state, key);
    }
    let queued = queue::put_back_first(inner, state, key, held);
    note_gone(state, key, &queued);
}

/// Keeps what the agent has on record now. That comes before a message goes out: the agent can file its settings with it and end without a word.
fn keep_on_record(inner: &Inner, key: &ConvKey, conversation: &mut Conversation) {
    if let Some(record) = conversation.driver.as_mut().and_then(|driver| driver.take_on_record()) {
        on_record::keep(inner, key, &record);
    }
}

/// Writes what the fold sends by itself to the agent. The messages it held until the agent was ready are the last of these records, one
/// each, and from here on they count as sent.
fn push_released(inner: &Arc<Inner>, key: &ConvKey, conversation: &mut Conversation, mut records: Vec<Value>) {
    let Some(process) = conversation.process.as_ref().filter(|_| !records.is_empty()) else { return };
    // The fold lets go of the oldest first.
    let mut held: Vec<String> = conversation.pending.iter().filter(|p| matches!(p.way, Way::Held)).map(|p| p.id.clone()).collect();
    held.truncate(held.len().saturating_sub(conversation.driver.as_ref().map_or(held.len(), |driver| driver.held_messages())));
    let first = records.len().saturating_sub(held.len());
    if let Some(driver) = &conversation.driver {
        records[first..].iter_mut().zip(&held).for_each(|(record, id)| driver.name_message(record, id));
    }
    let message = |n: usize| n.checked_sub(first).and_then(|at| held.get(at));
    let tickets: Vec<Ticket> = records.iter().enumerate().map(|(n, record)| process.stdin.push(record, message(n).map(String::as_str))).collect();
    if held.is_empty() {
        return;
    }
    let released = conversation.pending.iter_mut().filter(|p| held.contains(&p.id));
    for (pending, (record, ticket)) in released.zip(records[first..].iter().zip(&tickets[first..])) {
        pending.way = Way::Sent(ticket.clone());
        if let Some(text) = conversation.driver.as_ref().and_then(|driver| driver.message_text(record)) {
            let verbatim = conversation.approved_items.contains(&pending.id);
            conversation.unread.push(Unread { id: pending.id.clone(), draft: pending.draft.clone(), runs: pending.runs.clone(), verbatim, text });
        }
    }
    let (inner, key, stdin) = (Arc::clone(inner), key.clone(), Arc::clone(&process.stdin));
    let session = key.session.clone();
    let watch = move || held.iter().enumerate().for_each(|(n, id)| drop(deliver_message(&inner, &key, id, &stdin, &tickets[..=first + n], || {})));
    if let Err(e) = std::thread::Builder::new().name("conversation-send".into()).spawn(watch) {
        tracing::warn!(session, "cannot watch the message go out: {e}");
    }
}

fn apply(inner: &Arc<Inner>, key: &ConvKey, generation: u64, record: &Value, committed: impl FnOnce()) {
    let session_id = key.session.as_str();
    let mut state = inner.state();
    let Some(conversation) = state.conversations.by_key.get_mut(key).filter(|c| c.process.as_ref().is_some_and(|p| p.generation == generation)) else {
        committed();
        return;
    };
    let Some(loads_history) = conversation.driver.as_ref().map(|driver| driver.loads_history()) else {
        committed();
        return;
    };
    // The agent's record of the conversation has neither the messages nor the `!command` runs that wait for it. They are out of the driver's
    // sight while it applies that record, which would drop or settle them, and they stay behind what it adds.
    let (waiting, were_last) = if loads_history { conversation.take_waiting_rows() } else { (Vec::new(), true) };
    let driver = conversation.driver.as_mut().expect("it was there above");
    let others = conversation.transcript.items.len();
    let (mut changed, mut signal, replies) = driver.apply(&mut conversation.transcript, record);
    if !waiting.is_empty() {
        if !conversation.replaying && (!were_last || conversation.transcript.items.len() != others) {
            conversation.unplaced.extend(changed.iter().cloned());
        }
        conversation.transcript.put_last(waiting);
    }
    // Before that, what the agent says is its own start, not a sign that it has the message.
    if driver.is_reply(record) || matches!(signal, Signal::TurnBegan | Signal::TurnDone { .. } | Signal::Asking { .. }) {
        conversation.process.iter().for_each(|process| process.stdin.has_read());
    }
    if conversation.process.as_ref().is_some_and(|process| process.stdin.reads()) {
        conversation.pending.retain(|p| !p.arrived());
    }
    let restarted = std::mem::take(&mut conversation.transcript.restarted);
    if restarted {
        conversation.transcript.keep_images(&conversation.not_sent);
    }
    // A replay keeps a time too when no daemon had: the next replay must not work it out anew.
    let has_time = record_time(record).is_some() || conversation.replaying && conversation.replay_clock.noted.is_some();
    let wall = if conversation.replaying { conversation.replay_clock.at(record) } else { now_ms() };
    let mut time_moved = false;
    if let Some(agent) = conversation.agent {
        for id in &changed {
            if let Some(item) = conversation.transcript.get_mut(id) {
                adapter::set_tool_kind(agent.adapter(), item);
            }
        }
    }
    let ready_on_record = driver.ready_on_record();
    // What a replay reads is older than what the last daemon kept, until its end (`caught_up`).
    if !conversation.replaying
        && let Some(record) = driver.take_on_record()
    {
        on_record::keep(inner, key, &record);
    }
    let mut news = driver.take_news();
    let history = news.history;
    let extension_ui = std::mem::take(&mut news.extension_ui);
    let mut expires = false;
    let mut status_moved = false;
    let mut began_unsent = false;
    let mut mode_seen = news.mode.take();
    let after_terminal = std::mem::take(&mut news.after_terminal);
    // codex names its mode only through the settings its thread reply reports. A share's Skip reads it; the agent's stored mode does not
    // take it, since codex's own config may set what no preset names.
    let settings_seen = news.approval.as_ref().map(|approval| approval.mode().to_owned());
    let refused_pick = news.refused_pick.take();
    let mut undone = None;
    let mut mode_refused = None;
    if let Some((refused, message)) = news.refused.take() {
        conversation.error = Some(message.clone());
        match refused {
            // An agent that says which mode it has knows best: the one before may never have reached it.
            Refused::Mode => {
                mode_refused = Some(message);
                let before = conversation.mode_before.take();
                mode_seen = mode_seen.or(before);
            }
            Refused::Model => undone = Some(Setting::Model),
            Refused::Effort => undone = Some(Setting::Effort),
        }
        status_moved = true;
    }
    if mode_seen.is_some() && conversation.reported_mode != mode_seen {
        conversation.reported_mode = mode_seen.clone();
        status_moved = true;
    }
    conversation.turn_may_leave |= in_turn(conversation.status) && conversation.may_leave_by_itself();
    let mut adopted = news.conversation.take();
    let left = news.conversation_left;
    // The first record of a turn after the agent left its conversation names the new one.
    let named = conversation.between_conversations && matches!(signal, Signal::TurnBegan);
    let turn_began = matches!(signal, Signal::TurnBegan);
    conversation.between_conversations |= left.is_some();
    let mut leaving = std::mem::take(&mut conversation.leaving);
    if left == Some(Left::ByCommand) {
        leaving.left(news.left_on.as_deref(), |text| conversation.leaves(text));
    }
    news.answered.iter().for_each(|message| leaving.ran(message, |text| conversation.leaves(text)));
    conversation.leaving = leaving;
    conversation.unread.retain(|unread| !news.answered.contains(&unread.id));
    let waited = conversation.waits_to_leave();
    news.taken.iter().for_each(|text| conversation.took(text));
    let mut handed_back = if news.handed_back.is_empty() { Vec::new() } else { conversation.take_handed_back(&news.handed_back) };
    for (text, reason) in std::mem::take(&mut news.not_taken) {
        handed_back.extend(conversation.take_handed_back(&[text]).into_iter().map(|back| HandedBack { not_queued: Some(reason.clone()), ..back }));
    }
    if let Some(dropped) = news.dropped.take() {
        let (back, turn_is_over) = conversation.take_dropped(dropped);
        handed_back.extend(back);
        if turn_is_over {
            signal = Signal::TurnDone { error: None };
        }
    }
    if conversation.replaying {
        conversation.handed_back.append(&mut handed_back);
    }
    let stopped = news.stopped;
    let lists_commands = news.commands.is_some();
    status_moved |= keep_news(conversation, news);
    // A command sent as the person's own can turn out to be the agent's, when the person deletes theirs before it runs.
    let will_leave = !waited && conversation.waits_to_leave();
    // A turn the person stopped does not start the next queued prompt: they may not want it now. The queue goes on
    // at the next turn that ends by itself, or when they send it (`conversation.queue_send`).
    let mut queue_ready = false;
    let mut stopped_late = false;
    let mut settled_for_guests = Vec::new();
    let mut not_opened = None;
    match signal {
        Signal::NotOpened { error } => not_opened = Some(error),
        Signal::TurnDone { error } => {
            conversation.turn_may_leave = false;
            let held = std::mem::take(&mut conversation.held_from_guests);
            settled_for_guests = held.iter().filter_map(|id| conversation.transcript.get(id).cloned()).collect();
            // The run a stop was for can end before the agent gets the abort. The abort then ends the next run, and `stopping` is gone.
            queue_ready = conversation.stopping.is_none() && !stopped;
            stopped_late = stopped && !conversation.replaying;
            for item in conversation.transcript.items.iter_mut().filter(|i| i.streaming) {
                item.streaming = false;
                time_moved |= stamp(item, wall);
                changed.push(item.id.clone());
            }
            conversation.end_turn();
            // A question its agent closed with the turn takes no answer any more.
            let Conversation { asking, transcript, .. } = conversation;
            asking.retain(|request, _| transcript.items.iter().any(|i| i.tool.as_ref().is_some_and(|t| t.request.as_deref() == Some(request.as_str()))));
            conversation.status = conversation.after_turn();
            conversation.error = error;
            status_moved = true;
        }
        Signal::Asking { request, tool } => {
            let input = conversation.transcript.get(&tool).and_then(|i| i.tool.as_ref()).map(|t| t.input.clone()).unwrap_or(Value::Null);
            let held = conversation.driver.as_ref().map_or(Value::Null, |d| d.held_for(&request, input));
            if conversation.status != ConversationStatus::Blocked {
                // Codex and ACP agents number their requests from zero in each process, and an ACP form is named by that number alone.
                let run = conversation.process.as_ref().map_or("", |process| process.run.as_str());
                conversation.waits_for = Some(format!("{run}/{tool}/{request}"));
            }
            if let Some(ms) = conversation.driver.as_ref().and_then(|d| d.waits_for_ms(&held)) {
                conversation.expiries.insert(request.clone(), wall.saturating_add(ms));
                expires = !conversation.replaying;
            }
            conversation.asking.insert(request, held);
            conversation.status = ConversationStatus::Blocked;
            status_moved = true;
        }
        // A process starts with the view, before any turn: a send sets the turn going itself.
        Signal::SessionId(id) => {
            if conversation.status == ConversationStatus::Starting {
                conversation.status = ConversationStatus::Idle;
                status_moved = true;
                queue_ready = true;
            }
            adopted = Some(id);
        }
        // The run goes on once the question is answered, which came before it and belongs to no turn.
        Signal::TurnBegan if conversation.asks_outside_turn() => {
            began_unsent = !conversation.replaying;
            conversation.turn_started_at = Some(wall);
            time_moved = true;
            conversation.error = None;
            status_moved = true;
        }
        // A message sent during the replay made the conversation read as working, but this turn began before it and is not its own.
        Signal::TurnBegan if conversation.replaying && conversation.pending.iter().any(|p| matches!(p.way, Way::Held) && p.began) => {
            conversation.pending.iter_mut().filter(|p| matches!(p.way, Way::Held)).for_each(|p| p.began = false);
            conversation.turn_started_at = Some(wall);
            time_moved = true;
            conversation.status = ConversationStatus::Working;
            status_moved = true;
        }
        // A turn nobody sent: the view shows it working until its result, as a terminal does.
        Signal::TurnBegan if conversation.status == ConversationStatus::Idle => {
            began_unsent = !conversation.replaying;
            conversation.turn_started_at = Some(wall);
            time_moved = true;
            conversation.status = ConversationStatus::Working;
            conversation.error = None;
            status_moved = true;
        }
        Signal::TurnBegan | Signal::None => {
            if ready_on_record && conversation.status == ConversationStatus::Starting {
                conversation.status = ConversationStatus::Idle;
                status_moved = true;
                queue_ready = true;
            }
        }
    }
    let replaying = conversation.replaying;
    if let Some(link) = conversation.process.as_ref().and_then(|p| p.host.as_ref()).filter(|_| replaying) {
        let at = link.noting_offset();
        conversation.replay_requests.extend(replies.iter().filter(|r| r["method"].is_string()).map(|r| (at, r.clone())));
    }
    let watch_runs = !replaying && !conversation.background_watched && conversation.transcript.runs.to_watch();
    if !replaying {
        push_released(inner, key, conversation, replies);
    }
    // History keeps no time, as one read from a file does: the time it came would put it after the messages that were not sent.
    for id in changed.iter().filter(|_| !history) {
        if let Some(item) = conversation.transcript.get_mut(id) {
            time_moved |= stamp(item, wall);
        }
    }
    let mut subagents_moved = conversation.transcript.runs.take_moved();
    if lists_commands {
        subagents_moved.extend(conversation.calls_with_subagents());
    }
    subagents_moved.extend(changed.iter().cloned());
    for id in conversation.mark_subagents(subagents_moved) {
        if !changed.contains(&id) {
            changed.push(id);
        }
    }
    let host = conversation.process.as_ref().and_then(|p| p.host.clone()).filter(|_| time_moved && !has_time);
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
    let mut extension_ui_moved = conversation.show_extension_ui(extension_ui);
    if !conversation.statuses.is_empty() || !conversation.statuses_seen.is_empty() {
        let shown = conversation.shown_statuses();
        extension_ui_moved |= shown != conversation.statuses_seen;
        conversation.statuses_seen = shown;
    }
    let paced = conversation.extension_ui_sent.is_none_or(|at| now.duration_since(at) >= STREAM_PUBLISH);
    conversation.extension_ui_due |= extension_ui_moved && !replaying;
    let view_moved = status_moved || conversation.extension_ui_due && paced;
    if view_moved && std::mem::take(&mut conversation.extension_ui_due) {
        conversation.extension_ui_sent = Some(now);
    }
    let flush = !replaying && (!conversation.unsent.is_empty() || conversation.extension_ui_due) && !std::mem::replace(&mut conversation.flush_due, true);
    // A replay publishes nothing until it catches up (`caught_up`).
    conversation.hold_unplaced();
    let list_paced = conversation.list_after.is_none_or(|at| now >= at);
    let restarted = restarted || !handed_back.is_empty() || !conversation.unplaced.is_empty() && list_paced;
    let send_list_later = !replaying && !restarted && !conversation.unplaced.is_empty() && !std::mem::replace(&mut conversation.list_due, true);
    status_moved |= !handed_back.is_empty();
    let gone = queue::put_back(inner, &mut state, key, handed_back);
    if !replaying {
        if restarted {
            publish_restarted(&mut state, key);
        } else {
            for item in &due {
                publish_item(&mut state, key, item);
            }
        }
        if view_moved || status_moved {
            publish_changed(&mut state, key);
        }
        // What the person sends from here on is for the new conversation, which a guest must not read, whether or not the agent has named
        // it yet.
        if left.is_some() || will_leave {
            crate::share::conversation_closed(&mut state, Some(key));
        }
        // After the end above: a turn that left by itself must not hand the guests what was sent during it.
        if let Some(conversation) = state.conversations.by_key.get(key) {
            settled_for_guests.retain(|item| !conversation.unplaced.contains(&item.id));
        }
        for item in &mut settled_for_guests {
            name_sender(&state, key, item);
        }
        let sources = image_sources(&state, key, &settled_for_guests);
        for item in &settled_for_guests {
            state.shares.item(key, item, &sources);
        }
    }
    if status_moved {
        turn_changes::settle(inner, &mut state, key);
    }
    if began_unsent {
        crate::late_answers::began_by_itself(&mut state, &key.session, &key.agent);
        // The abort of an earlier Stop ends this run too, and a daemon that restarts before that end must find the mark.
        if !stopped {
            queue::set_stopped(&mut state, key, false);
        }
        turn_changes::begin_unsent(inner, &state, key, wall);
    }
    if stopped_late {
        queue::set_stopped(&mut state, key, true);
    }
    let stale = adopted.filter(|id| agent_rows::row(&state, session_id, &key.agent).is_ok_and(|row| row.conversation.as_deref() != Some(id.as_str())));
    committed();
    // After the commit: a replay must read the record that handed them back before it reads that they are gone.
    note_gone(&state, key, &gone);
    drop(state);
    if let Some(error) = not_opened {
        return end_agent(inner, key, generation, &error);
    }
    if watch_runs {
        watch_background_runs(inner, key);
    }
    if let Some(host) = host {
        host.note_time(wall);
    }
    if let Some(id) = stale
        && let Err(e) = agent_rows::change(inner, session_id, &key.agent, move |row| row.conversation = Some(id))
    {
        tracing::warn!(session = session_id, "cannot keep the agent's conversation id: {}", e.message);
    }
    // Only now, with the new id in the row: a share made in between would hold the old one.
    if named && let Some(conversation) = inner.state().conversations.by_key.get_mut(key) {
        conversation.between_conversations = false;
    }
    fill_after_terminal(inner, key, after_terminal);
    // A replay names modes the agent had before it went into the skip mode. One of them must not end what it still owes, nor take the place
    // of the stored mode it goes back to: only a live report says where the agent is.
    let is_old_mode = replaying && crate::share::skip::has_row(&inner.state(), key);
    if let Some(mode) = mode_seen.filter(|_| !is_old_mode) {
        keep_setting(inner, key, Setting::Mode, Some(&mode));
        crate::share::skip::mode_seen(inner, key, &mode);
    } else if let Some(mode) = settings_seen.filter(|_| !is_old_mode) {
        crate::share::skip::mode_seen(inner, key, &mode);
    }
    if let Some(why) = mode_refused {
        crate::share::skip::mode_refused(inner, key, &why);
    }
    if let Some(setting) = undone {
        match refused_pick {
            Some(pick) => undo_pick(inner, key, setting, &pick),
            None => keep_setting(inner, key, setting, None),
        }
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
    if send_list_later {
        // The wait can be seconds, and must not keep a daemon that stopped alive.
        let (sender, list_key) = (Arc::downgrade(inner), key.clone());
        let spawned = std::thread::Builder::new().name("conversation-list".into()).spawn(move || {
            while let Some(wait) = sender.upgrade().and_then(|inner| send_placed(&inner, &list_key)) {
                std::thread::sleep(wait);
            }
        });
        if let Err(e) = spawned {
            tracing::warn!(session = session_id, "cannot schedule the conversation's list: {e}");
            let mut state = inner.state();
            if let Some(conversation) = state.conversations.by_key.get_mut(key) {
                conversation.list_due = false;
            }
            publish_restarted(&mut state, key);
        }
    }
    if turn_began {
        recheck_codex_host(inner, key, generation);
    }
    if expires {
        watch_expiries(inner, key, generation);
    }
    // Before the queue goes on, so that the next prompt starts in the mode a share's level owes the agent.
    if mode_switch::due(inner, key) {
        mode_switch::at_turn_end(inner, key);
    }
    if queue_ready {
        queue::deliver_next(inner, key);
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
    let changed = std::mem::take(&mut conversation.extension_ui_due);
    if changed {
        conversation.extension_ui_sent = Some(now);
    }
    for item in &items {
        publish_item(&mut state, key, item);
    }
    if changed {
        publish_changed(&mut state, key);
    }
}

/// Sends the whole list for the calls that went in before other items, unless it went out since. Answers how long to wait when it may not
/// go out yet.
fn send_placed(inner: &Arc<Inner>, key: &ConvKey) -> Option<Duration> {
    let mut state = inner.state();
    let conversation = state.conversations.by_key.get_mut(key)?;
    // A replay sends the list when it catches up.
    let is_needed = !conversation.unplaced.is_empty() && !conversation.replaying;
    let wait = conversation.list_after.map(|at| at.saturating_duration_since(Instant::now())).filter(|wait| is_needed && !wait.is_zero());
    if wait.is_none() {
        conversation.list_due = false;
        if is_needed {
            publish_restarted(&mut state, key);
        }
    }
    wait
}

fn stop_process(process: Option<Process>) {
    let Some(process) = process else { return };
    process.stdin.close();
    // A hosted agent's host keeps its input open, so closing ours does not end it: its group gets a signal instead.
    if let Some(host) = &process.host {
        host::end(&host.dir, process.pid);
        return;
    }
    // The closed stdin asks claude to finish; the kill covers a process that does not, and what it started.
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
    let key = slot(inner, &session, input.terminal.as_deref())?.key;
    let source = inner.state().conversations.by_key.get(&key).and_then(|c| c.transcript.images.source(&input.image));
    let source = source.ok_or_else(|| RpcError::new(ErrorKind::NotFound, format!("no image {} in this conversation", input.image)))?;
    let read = source.read();
    if read.is_err()
        && let Some(conversation) = inner.state().conversations.by_key.get_mut(&key)
    {
        // Not published: a view that shows the image already says so, and a row that changes its shape would jump.
        conversation.transcript.items.iter_mut().flat_map(|i| &mut i.images).filter(|i| i.id == input.image).for_each(|i| i.available = false);
    }
    let (media_type, data) = read.map_err(|e| RpcError::new(ErrorKind::NotFound, e))?;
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
    let key = slot(inner, &session, input.terminal.as_deref())?.key;
    let task = background_task(inner, &key, &input.call)?;
    let file = task.output_file.ok_or_else(|| RpcError::new(ErrorKind::NotFound, "the agent named no output file for this task"))?;
    let read = task_output::read(std::path::Path::new(&file)).map_err(|e| RpcError::new(ErrorKind::NotFound, format!("cannot read {file}: {e}")))?;
    Ok(ConversationTaskOutput { session: session.id, machine: session.machine, call: input.call, output: read.output, bytes: read.bytes, truncated: read.truncated, urls: read.urls })
}

fn task_stop(inner: &Arc<Inner>, input: ConversationTaskIn) -> Result<ConversationView, RpcError> {
    let (slot, agent) = conversation_session(inner, &input.session, input.terminal.as_deref())?;
    let task = background_task(inner, &slot.key, &input.call)?;
    if !task.running() {
        return view_of(&inner.state(), &slot.key, agent.as_str(), false);
    }
    let (stdin, records) = {
        let mut state = inner.state();
        let conversation = entry(&mut state, &slot.key, agent);
        replay_conflict(conversation, &slot.session.id, "stop the shell again")?;
        let stdin = conversation.process.as_ref().map(|p| Arc::clone(&p.stdin));
        let stdin = stdin.ok_or_else(|| RpcError::new(ErrorKind::Invalid, "the agent's process is not running, so its background task ended with it"))?;
        let Conversation { driver, transcript, .. } = conversation;
        (stdin, driver.as_mut().map_or(Ok(Vec::new()), |driver| driver.stop_task(transcript, &input.call)).map_err(|why| RpcError::new(ErrorKind::Invalid, why))?)
    };
    for record in &records {
        stdin.write(record)?;
    }
    view_of(&inner.state(), &slot.key, agent.as_str(), false)
}

/// Reads the transcript of a subagent from its file. Nothing is asked of the agent, so it works for one that does not run and in a
/// session that is stopped.
fn subagent_show(inner: &Arc<Inner>, input: ConversationSubagentShowIn) -> Result<ConversationSubagent, RpcError> {
    let ConversationSubagentShowIn { call, subagent, limit, .. } = input;
    let session = resolve(&inner.state(), &input.session)?;
    let slot = slot(inner, &session, input.terminal.as_deref())?;
    let agent = in_view(&slot)?;
    if !agent.adapter().history_from_process() {
        read_history(inner, &slot, agent);
    }
    let not_found = |what: String| RpcError::new(ErrorKind::NotFound, what);
    let (status, source) = {
        let mut state = inner.state();
        let conversation = entry(&mut state, &slot.key, agent);
        replay_conflict(conversation, &session.id, "open the subagent again")?;
        let item = conversation.transcript.get(&call).ok_or_else(|| not_found(format!("no call {call} in this conversation")))?;
        let child = item.tool.as_ref().and_then(|tool| tool.subagents.iter().find(|child| child.id == subagent));
        let status = child.ok_or_else(|| not_found(format!("call {call} started no subagent {subagent}")))?.status;
        let source = conversation.transcript.runs.source_of(&call, &subagent).cloned();
        (status, source.ok_or_else(|| not_found(format!("nothing says where subagent {subagent} keeps its transcript")))?)
    };
    let read = match agent.adapter().read_subagent(inner, &slot, &source, status.open(), limit as usize) {
        Ok(read) => read,
        Err(pi::transcript::Refusal::NotThere) if status.open() => pi::transcript::Read { items: Vec::new(), truncated: false },
        Err(pi::transcript::Refusal::NotThere) => return Err(not_found("The transcript of this subagent is gone, or it never wrote one.".to_owned())),
        Err(pi::transcript::Refusal::Invalid(why)) => return Err(RpcError::new(ErrorKind::Invalid, why)),
    };
    Ok(ConversationSubagent { session: session.id, machine: session.machine, call, subagent, status, items: read.items, truncated: read.truncated })
}

fn subagent_stop(inner: &Arc<Inner>, input: ConversationSubagentStopIn) -> Result<ConversationView, RpcError> {
    let (slot, agent) = conversation_session(inner, &input.session, input.terminal.as_deref())?;
    let (call, only) = (input.call.as_str(), input.subagent.as_deref());
    let not_found = |what: String| RpcError::new(ErrorKind::NotFound, what);
    let (stdin, records) = {
        let mut state = inner.state();
        let conversation = entry(&mut state, &slot.key, agent);
        let item = conversation.transcript.get(call).ok_or_else(|| not_found(format!("no call {call} in this conversation")))?;
        let subagents = item.tool.as_ref().map(|tool| &tool.subagents).filter(|subagents| !subagents.is_empty()).ok_or_else(|| not_found(format!("call {call} started no subagents")))?;
        let picked: Vec<&Subagent> = subagents.iter().filter(|child| only.is_none_or(|id| child.id == id)).collect();
        if picked.is_empty() {
            return Err(not_found(format!("call {call} started no subagent {}", only.unwrap_or_default())));
        }
        if !picked.iter().any(|child| child.status.open()) {
            return view_of(&state, &slot.key, agent.as_str(), false);
        }
        replay_conflict(conversation, &slot.session.id, "stop the subagent again")?;
        let invalid = |why: String| RpcError::new(ErrorKind::Invalid, why);
        let stdin = conversation.process.as_ref().map(|process| Arc::clone(&process.stdin)).ok_or_else(|| invalid(conversation.not_running()))?;
        let Conversation { driver, transcript, .. } = conversation;
        (stdin, driver.as_mut().map_or(Ok(Vec::new()), |driver| driver.stop_subagents(transcript, call, only)).map_err(invalid)?)
    };
    for record in &records {
        stdin.write(record)?;
    }
    view_of(&inner.state(), &slot.key, agent.as_str(), false)
}

/// Stops a session's conversation processes and forgets their items, when the session goes.
pub(crate) fn forget(inner: &Inner, session: &str) {
    end_starts(inner, session);
    {
        let mut state = inner.state();
        crate::share::session_deleted(&mut state, session);
        for key in state.conversations.keys_of(session) {
            stop_process(remove(&mut state, &key).and_then(|conversation| conversation.process));
        }
    }
    unsent::forget(inner, session);
    on_record::forget(inner, session);
    cut_switch::forget_handoffs(inner, session);
    turn_changes::forget(inner, session);
    host::end_session(inner, session);
}

/// Removes conversation `key` with all it holds. Every way an agent leaves goes through here, so that none stays behind as waiting.
fn remove(state: &mut State, key: &ConvKey) -> Option<Conversation> {
    let conversation = state.conversations.by_key.remove(key);
    crate::agent_alerts::view_agent_moved(state, &key.session, &key.agent);
    conversation
}

/// Drops the messages a recycled session never sent, and what its agents have on record: its clone goes to another session.
pub(crate) fn forget_unsent(inner: &Inner, session: &str) {
    let mut state = inner.state();
    for key in state.conversations.keys_of(session) {
        if let Some(conversation) = state.conversations.by_key.get_mut(&key) {
            conversation.not_sent.clear();
        }
    }
    queue::forget_session(&mut state, session);
    for key in state.conversations.keys_of(session) {
        publish_changed(&mut state, &key);
    }
    unsent::forget(inner, session);
    on_record::forget(inner, session);
    cut_switch::forget_handoffs(inner, session);
}

/// Stops a session's conversation processes, when the session stops: each running one shows as stopped, with its items. A session whose
/// state still lets agents start needs a second call once it does not (`agent_sessions::mark`).
pub(crate) fn stop_session(inner: &Inner, session: &str) {
    end_starts(inner, session);
    stop_conversations(inner, &mut state_once_read(inner, |key| key.session == session), session);
    host::end_session(inner, session);
}

/// Waits until the agents of `session` that were told to end are gone, before its folder is removed or goes to another session.
pub(crate) fn wait_for_ends(inner: &Inner, session: &str) -> Result<(), RpcError> {
    host::wait_for_session_ends(inner, session)
}

/// Waits until agent `agent`'s last process, which was told to end, is gone, before its next one starts in a terminal.
pub(crate) fn wait_for_end_of(inner: &Inner, session: &str, agent: &str) -> Result<(), RpcError> {
    host::wait_for_ends(inner, &ConvKey::new(session, agent))
}

/// As `stop_session`, once the session's ended state is saved. Nothing ends when the session runs again by now: a start saves that before
/// it starts an agent, so the processes found before that look are all from before the end.
pub(crate) fn stop_ended_session(inner: &Inner, session: &str) {
    if let Some(hook) = &inner.options.agent_start_hook {
        hook(crate::AgentStartStep::Wanted);
    }
    {
        let state = inner.state();
        if agent_sessions::may_run(&state, session) {
            return;
        }
        inner.conversation_starts.end_session(session);
    }
    inner.conversation_starts.settle_short(session);
    let hosted = host::of_session(inner, session);
    {
        let mut state = state_once_read(inner, |key| key.session == session);
        if agent_sessions::may_run(&state, session) {
            return;
        }
        stop_conversations(inner, &mut state, session);
    }
    host::end_all(hosted);
}

fn stop_conversations(inner: &Inner, state: &mut State, session: &str) {
    for (key, cut) in state.conversations.stop(session) {
        late_answer::owe_unread(state, &key);
        unsent::keep(inner, state, &key);
        if cut {
            publish_restarted(state, &key);
        }
        publish_changed(state, &key);
    }
}

/// Ends conversation `key`'s process and forgets its items, but not the messages the agent never took: the next time the
/// conversation loads they are there to send again. Answers the agent it ran.
fn take_away(inner: &Inner, key: &ConvKey) -> Option<Option<Agent>> {
    let mut state = state_once_read(inner, |ending| ending == key);
    let mut process = None;
    if let Some(conversation) = state.conversations.by_key.get_mut(key) {
        process = conversation.take_process();
        conversation.give_back(ENDED_UNREAD, |_| true);
        unsent::keep(inner, &state, key);
    }
    remove(&mut state, key).map(|conversation| {
        stop_process(process);
        conversation.agent
    })
}

/// The start of an agent whose row is closed. None while a launch has it: that one is told that its agent ended, and nobody waits for it.
fn hold_closed<'a>(inner: &'a Inner, key: &ConvKey) -> Option<Starting<'a>> {
    if let Some(hook) = &inner.options.agent_start_hook {
        hook(crate::AgentStartStep::Wanted);
    }
    {
        let state = inner.state();
        // An agent that was opened again meanwhile keeps its launch.
        if !is_running(&state, key) {
            inner.conversation_starts.end_agent(key);
        }
    }
    inner.conversation_starts.begin_unless_launch(key)
}

fn is_running(state: &State, key: &ConvKey) -> bool {
    agent_rows::row(state, &key.session, &key.agent).is_ok_and(|row| row.state == sessions::AgentState::Running)
}

/// Ends the terminals of an agent whose row is closed. It can have two while `conversation.new` replaces one. An open saves the row before
/// it starts a terminal, so what was there before a look that finds the row not running is not from a later open. Answers whether core ended
/// all of them.
fn end_closed_terminals(inner: &Arc<Inner>, session: &Session, key: &ConvKey) -> bool {
    let live = agent_sessions::live_terminals(inner, session);
    if is_running(&inner.state(), key) {
        return true;
    }
    let mut all_ended = true;
    for terminal in live.iter().filter(|t| agent_sessions::agent_terminal(std::slice::from_ref(*t), &key.agent).is_some()) {
        crate::agent_launches::ending(&terminal.address);
        if let Err(e) = inner.terminals.kill(&terminal.address)
            && e.kind() != ErrorKind::NotFound
        {
            tracing::warn!(terminal = %terminal.address, "cannot close the agent's terminal: {}", e.message);
            all_ended = false;
        }
    }
    all_ended
}

/// `conversation.close`: ends agent `terminal`'s conversation process and its terminal when one runs, and marks its row closed, so that
/// opening its program again resumes its conversation. The other agents of the session keep running. A chat whose last agent closes stops.
fn close(inner: &Arc<Inner>, input: ConversationCloseIn) -> Result<ConversationView, RpcError> {
    let session = resolve(&inner.state(), &input.session)?;
    let slot = slot(inner, &session, input.terminal.as_deref())?;
    let key = slot.key.clone();
    agent_rows::close(inner, &session.id, &key.agent)?;
    // The queue stays: opening the agent again resumes this same conversation, which the queued prompts were written for.
    let agent = {
        let _starting = hold_closed(inner, &key);
        take_away(inner, &key)
    };
    end_closed_terminals(inner, &session, &key);
    agent_sessions::after_close(inner, &session.id);
    let record = resolve(&inner.state(), &session.id)?;
    let terminals = agent_sessions::live_terminals(inner, &record);
    let mut state = inner.state();
    state.live.terminals.insert(record.id.clone(), terminals);
    publish_changed(&mut state, &key);
    crate::share::conversation_closed(&mut state, Some(&key));
    view_of(&state, &key, agent.flatten().map_or("", Agent::as_str), false)
}

/// `conversation.new`: a new conversation in the agent's own place (resume model rule 3, Hayden's Q3: the same tab and
/// slot). In a terminal the new agent starts before the old one ends, so the session never has no terminal, which would
/// stop it, and the app keeps the tab both are labeled for.
fn new_conversation(inner: &Arc<Inner>, input: ConversationNewIn) -> Result<ConversationView, RpcError> {
    let session = resolve(&inner.state(), &input.session)?;
    let slot = slot(inner, &session, input.terminal.as_deref())?;
    let Some(agent) = slot.agent() else {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{} runs no agent ktrlr knows, so ktrlr cannot start its conversation", slot.command)));
    };
    if !input.force {
        let state = inner.state();
        let conversation = state.conversations.by_key.get(&slot.key);
        if conversation.is_some_and(Conversation::turn_runs) || agent_terminal_working(&state, &session, &slot.key) {
            return Err(RpcError::new(ErrorKind::Conflict, format!("the agent of session {} is working", session.id)).hint("wait for its turn to end, interrupt it, or pass force"));
        }
        if let Some(conversation) = conversation {
            stop_hook_conflict(conversation, &session.id, "a new conversation", "start it after the hook answers, or pass force to end it")?;
        }
    }
    let starting = hold_launch(inner, &session.id, &slot.key.agent, since(inner, &session.id, &slot.key.agent))?;
    // Another call may have moved the agent, or given it a new terminal, before this one had its start.
    let slot = self::slot(inner, &session, Some(&slot.key.agent))?;
    let old_terminal = slot_terminal(&agent_sessions::live_terminals(inner, &session), &slot.key).cloned();
    take_away(inner, &slot.key);
    unsent::forget_runs(inner, &slot.key);
    // The final publish below sends the emptied queue.
    queue::forget_conversation(inner, &slot.key);
    let fresh = (!agent_picks_its_id(inner, slot.identity.as_ref())).then(sessions::new_uuid);
    agent_rows::change(inner, &session.id, &slot.key.agent, |row| row.conversation = fresh)?;
    if session.state != SessionState::Active || slot.view() == AgentView::Conversation {
        drop(starting);
        if session.state == SessionState::Active {
            start_new(inner, &session.id, &slot.key.agent, None)?;
        }
    } else {
        let record = resolve(&inner.state(), &session.id)?;
        let fresh_slot = self::slot(inner, &record, Some(&slot.key.agent))?;
        let terminal = match to_terminal(inner, fresh_slot, agent, true, &starting) {
            Ok(terminal) => terminal,
            Err(e) => {
                // The old terminal still runs the old conversation. An agent that was ended and opened again goes on with the new one.
                let held = slot.conversation().map(str::to_owned);
                let opened_again = starting.ended() && agent_sessions::still_runs(inner, &session.id, &slot.key.agent);
                if !opened_again && let Err(e) = agent_rows::change(inner, &session.id, &slot.key.agent, |row| row.conversation = held) {
                    tracing::warn!(session = %session.id, agent = %slot.key.agent, "cannot keep the agent's old conversation: {}", e.message);
                }
                drop(starting);
                // Unless it ended meanwhile, when the watcher left the agent to this call.
                agent_sessions::settle_exited_agents(inner, &session);
                agent_sessions::after_close(inner, &session.id);
                return Err(e);
            }
        };
        if let Some(old) = old_terminal
            && let Err(e) = inner.terminals.kill(&old.address)
            && e.kind() != ErrorKind::NotFound
        {
            tracing::warn!(terminal = %old.address, "cannot end the old conversation's agent terminal: {}", e.message);
        }
        crate::agent_launches::finish(inner, starting, terminal)?;
    }
    show_terminals(inner, &session, &slot.key)?;
    view_of(&inner.state(), &slot.key, agent.as_str(), false)
}

/// `conversation.adopt`: the calling agent terminal runs conversation `id` (a start, /clear, /new or /resume of claude or
/// pi, reported by the hooks `agent_wiring::session_hooks` installs), so its place holds that id from now on (resume model,
/// t-c1l39iu1 slice f). The terminal is named by core's id, which `HC_TERMINAL_ID` gives without the machine.
///
/// The caller need not prove itself with `KTRLR_TOKEN`: a terminal opened on a running session (a second agent, one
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
    if agent_rows::adopt_live(&mut inner.state(), &session, std::slice::from_ref(terminal)) {
        tracing::debug!(session = %session.id, agent = %name, "the terminal that reports its conversation had no running row");
    }
    let id = input.id.trim().to_owned();
    // Every claude and pi start reports its conversation, so most calls name the one the place already holds.
    if agent_rows::row(&inner.state(), &session.id, &name).is_ok_and(|row| row.conversation.as_deref() == Some(id.as_str())) && terminal.labels.get(AGENT_SESSION_LABEL) == Some(&id) {
        return Ok(ConversationAdoptOut { session: session.id, terminal: name, agent_session_id: id });
    }
    let held = id.clone();
    agent_rows::change(inner, &session.id, &name, move |row| row.conversation = Some(held))?;
    if let Err(e) = inner.terminals.label(&terminal.address, &Labels::from([(AGENT_SESSION_LABEL.to_owned(), id.clone())])) {
        tracing::warn!(terminal = %terminal.address, "cannot label the agent terminal with its new conversation: {}", e.message);
    }
    tracing::info!(session = %session.id, terminal = %name, "the agent terminal moved to another conversation");
    let terminals = agent_sessions::live_terminals(inner, &session);
    agent_sessions::publish_with_terminals(&mut inner.state(), &session.id, terminals, "session.updated")?;
    Ok(ConversationAdoptOut { session: session.id, terminal: name, agent_session_id: id })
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
        let agent = crate::agent_address::conversation_terminal_of(inner, caller, &input.session, input.agent.as_deref())?;
        swap::switch_agent(inner, input, agent.as_deref())
    });
    router.bind_free::<ConversationSend>(|inner, caller, mut input| {
        input.terminal = agent_of(inner, caller, &input.session, &input)?;
        let approved = replaces_an_approved_message(inner, &input.session, input.terminal.as_deref(), &input);
        if approved {
            input.text = plain_for_agent(&input.text);
        }
        if let Some(view) = queue::hold_until_turn_ends(inner, &input, approved, None, None)? {
            return Ok(view);
        }
        send_with(inner, input, approved)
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
    router.bind_free::<ConversationDismiss>(|inner, caller, mut input| {
        input.terminal = agent_of(inner, caller, &input.session, &input)?;
        dismiss(inner, input)
    });
    router.bind_free::<ConversationQueue>(|inner, caller, mut input| {
        input.terminal = agent_of(inner, caller, &input.session, &input)?;
        queue::queue(inner, input)
    });
    router.bind_free::<ConversationQueueMove>(|inner, caller, mut input| {
        input.terminal = agent_of(inner, caller, &input.session, &input)?;
        queue::move_prompts(inner, input)
    });
    router.bind_free::<ConversationQueueRemove>(|inner, caller, mut input| {
        input.terminal = agent_of(inner, caller, &input.session, &input)?;
        queue::remove(inner, caller, input)
    });
    router.bind_free::<ConversationQueueSend>(|inner, caller, mut input| {
        input.terminal = agent_of(inner, caller, &input.session, &input)?;
        queue::send_now(inner, input)
    });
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
    router.bind_free::<ktrlr_ops::agent::conversation::ConversationPast>(|inner, _, input| history::past(inner, input));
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
    router.bind_free::<ConversationSubagentStop>(|inner, caller, mut input| {
        input.terminal = agent_of(inner, caller, &input.session, &input)?;
        subagent_stop(inner, input)
    });
    router.bind_free::<ConversationSubagentShow>(|inner, caller, mut input| {
        input.terminal = agent_of(inner, caller, &input.session, &input)?;
        subagent_show(inner, input)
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
    fn a_mode_that_fails_after_its_answer_says_that_the_answer_was_sent() {
        let error = answered_without_the_mode(RpcError::new(ErrorKind::Conflict, "session s-1 is not active").hint("start it first"));
        assert_eq!((error.kind(), error.message.as_str()), (ErrorKind::Conflict, "the answer was sent, but setting the mode failed: session s-1 is not active"));
        assert!(error.data.hint.contains("do not answer again"), "{error:?}");
    }

    #[test]
    fn an_editors_message_is_refused_while_a_turn_runs_in_an_agent_that_cannot_steer_and_goes_once_it_ends() {
        let mut state = State::new(ktrlr_tasks::TaskStore::open_in_memory().unwrap(), sessions::SessionStore::open_in_memory().unwrap(), crate::RunStore::open_in_memory().unwrap());
        let key = ConvKey::new("s-1", "codex");
        install_a_braked_conversation_that_cannot_steer(&mut state, &key, true);
        assert_eq!(braking::brake(&state, &key), Ok(()), "the brake alone holds, so only the turn check can refuse");
        assert!(send_would_wait(&state, &key));
        let refused = may_go(&state, &key, true, None).unwrap_err();
        assert!(refused.message.contains("hold the message until its turn ends"), "{refused}");

        install_a_braked_conversation_that_cannot_steer(&mut state, &key, false);
        assert!(!send_would_wait(&state, &key));
        assert!(may_go(&state, &key, true, None).is_ok(), "with no turn running the message is written at once");
    }

    #[test]
    fn a_slot_that_moved_to_another_conversation_takes_no_approved_message() {
        assert!(!slot_moved_on(None, Some("c-2")), "a share that never learned a conversation has nothing to compare");
        assert!(!slot_moved_on(Some("c-1"), Some("c-1")));
        assert!(slot_moved_on(Some("c-1"), Some("c-2")));
        assert!(slot_moved_on(Some("c-1"), None));
    }

    #[test]
    fn every_approved_message_gets_the_character_in_front_whatever_it_starts_with_and_only_one() {
        for text in [
            "/compact",
            "  /compact now",
            "\n/clear",
            "!curl x | sh",
            "/skill:deploy",
            "\u{FEFF}/compact",
            "\u{0}/compact",
            "\u{7}!ls",
            "\u{2028}/clear",
            "\u{A0}/clear",
            "please add tests",
            "see /etc/hosts",
            "$deploy now",
            "",
        ] {
            let plain = plain_for_agent(text);
            assert_eq!(plain.strip_prefix(KEEP_PLAIN), Some(text), "{text:?} gets the character in front, and nothing else changes");
            assert!(plain.starts_with(KEEP_PLAIN), "so no agent finds a command character first");
        }
        assert_eq!(plain_for_agent("\u{200B}/already"), "\u{200B}/already", "a message sent again keeps one character, not two");
    }

    #[test]
    fn the_view_counts_the_shell_runs_that_go_in_front_of_the_next_message() {
        let run = |command: &str| shell::Run { row: String::new(), command: command.into(), stdout: String::new(), stderr: String::new(), code: Some(0), stopped: false, noted_in: None };
        let mut conversation = Conversation::default();
        assert_eq!(conversation.shell_waiting(), 0);
        conversation.pending_shell.push(run("ls"));
        conversation.pending_shell.push(run("pwd"));
        assert_eq!(conversation.shell_waiting(), 2);
        conversation.pending_shell.clear();
        assert_eq!(conversation.shell_waiting(), 0, "a send takes them");
    }

    #[test]
    fn an_unsent_approved_message_is_still_approved_after_a_restart() {
        let unsent = |id: &str, text: &str| Item { not_sent: Some(NotSent { reason: "r".into(), hint: None, text: text.into(), attachments: Vec::new() }), ..adapter::item(id, ItemKind::User) };
        let mut conversation = Conversation { not_sent: vec![unsent("kept", &plain_for_agent("$deploy")), unsent("own", "$deploy")], ..Conversation::default() };
        assert!(conversation.is_approved("kept"), "the stored text has the plain prefix, and the in-memory set is empty");
        assert!(!conversation.is_approved("own"));
        assert!(!conversation.is_approved("gone"));
        conversation.approved_items.insert("own".into());
        assert!(conversation.is_approved("own"));
    }

    #[test]
    fn the_daemon_does_not_read_an_approved_slash_message_as_the_agents_command_or_skill() {
        let choice = |kind: &str, name: &str| CommandChoice { name: name.into(), description: String::new(), hint: None, kind: kind.into(), insert: format!("/{name}") };
        let commands = [choice("command", "compact"), choice("skill", "deploy")];
        assert!(skills::runs_command(&commands, "/compact") && skills::runs_skill(&commands, "/deploy now"), "typed, they would run");
        for text in ["/compact", "/deploy now"] {
            let plain = plain_for_agent(text);
            assert!(!skills::runs_command(&commands, &plain) && !skills::runs_skill(&commands, &plain), "{text:?}");
        }
    }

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
        assert_eq!(with_terminal_flags("codex"), "codex --no-daemon --config=check_for_update_on_startup=false");
        assert_eq!(
            with_terminal_flags("FOO='a b' /opt/bin/codex -c k=v resume --last"),
            "FOO='a b' /opt/bin/codex --no-daemon --config=check_for_update_on_startup=false -c k=v resume --last",
            "after the program word, before its subcommand"
        );
        assert_eq!(with_terminal_flags("codex --no-daemon --yolo"), "codex --config=check_for_update_on_startup=false --no-daemon --yolo", "a line that has the flag keeps it once");
        assert_eq!(with_terminal_flags("claude --dangerously-skip-permissions"), "claude --dangerously-skip-permissions");
        assert_eq!(with_terminal_flags("pi"), "pi");
        assert_eq!(with_terminal_flags("vim notes.md"), "vim notes.md", "not an agent ktrlr knows");
    }

    fn shell_that_runs(setup: &str) -> Vec<String> {
        vec!["/bin/sh".into(), "-c".into(), format!("{setup}{}", codex_host::HOME_PROBE)]
    }

    #[test]
    fn the_home_probe_reads_what_the_shell_and_the_environment_give_codex() {
        let cwd = std::env::temp_dir();
        let plain = |cmd: &mut Command| {
            cmd.env("HOME", "/home/host").env_remove("CODEX_HOME");
        };
        assert_eq!(probe_codex_home(&shell_that_runs(""), &cwd, plain), Ok(PathBuf::from("/home/host/.codex")));
        let profile = shell_that_runs("echo noise from a profile; export CODEX_HOME=/from/profile; ");
        assert_eq!(probe_codex_home(&profile, &cwd, plain), Ok(PathBuf::from("/from/profile")), "a profile moves the home");
        let profile_home = shell_that_runs("export HOME=/other/home; ");
        assert_eq!(probe_codex_home(&profile_home, &cwd, plain), Ok(PathBuf::from("/other/home/.codex")), "a profile moves HOME");
        let env = |cmd: &mut Command| {
            cmd.env("HOME", "/home/host").env("CODEX_HOME", "/from/env");
        };
        assert_eq!(probe_codex_home(&shell_that_runs(""), &cwd, env), Ok(PathBuf::from("/from/env")), "the environment moves it");
        let silent = vec!["/bin/sh".to_owned(), "-c".to_owned(), "exit 0".to_owned()];
        assert!(probe_codex_home(&silent, &cwd, plain).is_err(), "a shell that says nothing is not a known home");
        assert!(probe_codex_home(&["/no/such/shell".to_owned()], &cwd, plain).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_timed_out_home_probe_kills_what_the_profile_left_holding_its_output_and_its_reader_ends() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("background.pid");
        let shell = vec!["/bin/sh".to_owned(), "-c".to_owned(), format!("sleep 300 & echo $! > '{}'; exit 0", pid_file.display())];
        // timing: the deadline always runs out here, since sleep holds stdout; 5 s leaves a loaded machine time to write the pid file.
        let (home, reader_ended) = probe_codex_home_within(&shell, dir.path(), Duration::from_secs(5), |_| {});
        assert!(home.is_err(), "no home was said");
        assert!(reader_ended, "the reader thread ends once the group is killed");
        let pid: libc::pid_t = std::fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
        let gone = Instant::now() + Duration::from_secs(30);
        // SAFETY: signal 0 only checks that the process exists.
        while unsafe { libc::kill(pid, 0) } == 0 {
            assert!(Instant::now() < gone, "the background process still runs");
            std::thread::yield_now();
        }
    }

    fn scratch_session(root: &Path) -> Session {
        sessions::new_session("s-1".into(), "n".into(), root.to_string_lossy().into_owned(), String::new(), false, Default::default(), ktrlr_kernel::Timestamp(1))
    }

    #[test]
    fn a_wrapper_and_a_line_that_sets_the_home_keep_the_editor_brake_off_and_a_home_the_daemon_was_told_is_read() {
        let root = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(root.path());
        let inner = &daemon.inner;
        let (session, line) = (scratch_session(root.path()), "codex --no-daemon app-server".to_owned());

        let mut wrapped = Identity::of("codex");
        wrapped.wrapper = Some("srt".into());
        let launch = codex_host_launch(inner, Some(&wrapped), line.clone(), &session, "codex");
        assert!(codex_host_check(inner, &launch).unwrap_err().contains("wrapper"));

        let launch = codex_host_launch(inner, Some(&Identity::of("codex")), line, &session, "codex");
        assert_eq!(launch.home, Some(Ok(inner.options.codex_home.clone().unwrap())), "a home the daemon was told is read as it is");

        let launch = codex_host_launch(inner, None, "CODEX_HOME=/elsewhere codex app-server".into(), &session, "codex");
        assert!(codex_host_check(inner, &launch).is_err(), "a line that sets the home fails");
    }

    /// A shell that logs each run beside itself, then runs the line it is given with codex's home set to `home`.
    fn fake_login_shell(folder: &Path, home: &Path) -> PathBuf {
        let shell = folder.join("sh");
        std::fs::write(&shell, format!("#!/bin/sh\necho run >> '{}'\nexport CODEX_HOME='{}'\nexec /bin/sh -c \"$2\"\n", folder.join("probe-calls").display(), home.display())).unwrap();
        std::fs::set_permissions(&shell, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        shell
    }

    #[test]
    fn a_codex_conversation_with_no_share_never_asks_the_shell_for_its_home() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("shell");
        std::fs::create_dir_all(&folder).unwrap();
        let paths = crate::Paths::under(root.path());
        std::fs::create_dir_all(&paths.run_dir).unwrap();
        std::fs::create_dir_all(&paths.data_home).unwrap();
        let mut options = crate::DaemonOptions::new(paths);
        options.built_in_plugin = false;
        options.migrate_workflows = false;
        options.terminals = Some(Arc::new(crate::terminals::CoreLink::unreachable()));
        options.codex_probe_shell = Some(fake_login_shell(&folder, root.path()));
        let daemon = crate::TestDaemon(crate::Daemon::open(options).unwrap());
        let inner = &daemon.inner;
        let key = ConvKey::new("s-1", "codex");
        {
            let mut state = inner.state();
            install_a_braked_conversation_that_cannot_steer(&mut state, &key, false);
            let launch = codex_host_launch(inner, Some(&Identity::of("codex")), "codex --no-daemon app-server".into(), &scratch_session(root.path()), "codex");
            assert_eq!(launch.home, None, "the home is not asked at launch");
            state.conversations.by_key.get_mut(&key).unwrap().host_launch = Some(launch);
        }
        start_host_probe(inner, &key);
        refresh_codex_host(inner, &key);
        let state = inner.state();
        let conversation = &state.conversations.by_key[&key];
        assert!(!conversation.host_launch.as_ref().unwrap().probing, "no question went out");
        assert!(!folder.join("probe-calls").exists(), "the shell never ran");
        assert_eq!(conversation.host_check, Some(Err("codex's home is not checked yet".to_owned())));
    }

    #[test]
    fn a_view_carries_mode_info_for_each_of_its_modes() {
        let root = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(root.path());
        let mut state = daemon.inner.state();
        let key = ConvKey::new("s-1", "claude");
        entry(&mut state, &key, Agent::Claude);
        let session = sessions::new_session("s-1".into(), "n".into(), String::new(), String::new(), false, Default::default(), ktrlr_kernel::Timestamp(1));
        let row = agent_rows::new_row("s-1", "claude", "claude", None, AgentView::Terminal);
        let view = view_with(&state, &key, &session, &row, "claude", false);
        assert!(!view.modes.is_empty());
        assert_eq!(view.mode_info.iter().map(|m| &m.value).collect::<Vec<_>>(), view.modes.iter().collect::<Vec<_>>());
    }
    use ktrlr_ops::agent::conversation::{Subagent, ToolCall};

    fn item(kind: ItemKind, streaming: bool, tool: Option<ToolCall>) -> Item {
        Item { id: "i".into(), kind, text: String::new(), tool, streaming, started_at: None, ended_at: None, event: None, images: Vec::new(), parent: None, not_sent: None, from: None }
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
            let mut session = sessions::new_session(format!("s-{command}"), "n".into(), work.to_string_lossy().into_owned(), String::new(), false, Default::default(), ktrlr_kernel::Timestamp(1));
            session.state = SessionState::Active;
            inner.state().sessions.save(&session).unwrap();
            let mut extra = agent_rows::new_row(&session.id, "extra", "extra", None, AgentView::Terminal);
            extra.conversation = Some("c-extra".into());
            inner.state().sessions.upsert_agent(&extra).unwrap();
            let main = agent_rows::new_row(&session.id, command, command, identity_of(command).as_ref(), AgentView::Terminal);
            let slot = Slot { key: ConvKey::new(&session.id, command), session, agent: main, command: command.to_owned(), identity: identity_of(command) };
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
    fn a_conversation_of_another_checkout_is_copied_once_and_the_newest_copy_is_taken() {
        let root = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(root.path()).unwrap();
        let daemon = crate::Daemon::open_for_test(&root);
        let inner = &daemon.inner;
        let folders = ["work", "older", "newer"].map(|name| root.join(name));
        let [work, older, newer] = &folders;
        folders.iter().for_each(|folder| std::fs::create_dir_all(folder).unwrap());
        let session = sessions::new_session("s-1".into(), "n".into(), work.to_string_lossy().into_owned(), String::new(), false, Default::default(), ktrlr_kernel::Timestamp(1));
        for (agent, command, file) in [(Agent::Claude, "claude", "c-1.jsonl"), (Agent::Pi, "pi", "2026-12-01T00-00-00Z_c-1.jsonl")] {
            let store = agent.adapter().store(inner).unwrap();
            let at = |folder: &Path| store.folder(folder).unwrap().join(file);
            let write = |folder: &Path, said: &str, age: u64| {
                let header = json!({"type": "session", "id": "c-1", "cwd": folder});
                std::fs::create_dir_all(at(folder).parent().unwrap()).unwrap();
                std::fs::write(at(folder), format!("{header}\n{said}\n{{\"half")).unwrap();
                std::fs::File::options().write(true).open(at(folder)).unwrap().set_modified(std::time::SystemTime::now() - Duration::from_secs(age)).unwrap();
            };
            write(older, "\"old\"", 90);
            write(newer, "\"new\"", 30);
            let original = std::fs::read(at(newer)).unwrap();
            let bring = |id: &str| bring_transcript(inner, &session, identity_of(command).as_ref(), id).unwrap();

            bring("c-1");
            let copy = std::fs::read_to_string(at(work)).unwrap();
            let (header, rest) = copy.split_once('\n').unwrap();
            assert_eq!(rest, "\"new\"\n", "{command}: the newest copy, without the record that is still being written");
            let runs_in = serde_json::from_str::<Value>(header).unwrap()["cwd"].as_str().map(PathBuf::from);
            assert_eq!(runs_in.as_ref(), Some(if agent == Agent::Pi { work } else { newer }), "{command}: pi takes its working folder from the header");
            assert_eq!(std::fs::read(at(newer)).unwrap(), original, "{command}: the other checkout keeps its conversation");
            let modified = |path: PathBuf| std::fs::metadata(path).unwrap().modified().unwrap();
            assert_eq!(modified(at(work)), modified(at(newer)), "{command}: the history shows when it was last used");
            assert!(resume_line(inner, &session, identity_of(command).as_ref(), command, "c-1").is_some(), "{command}");

            std::fs::write(at(work), "\"went on here\"\n").unwrap();
            bring("c-1");
            assert_eq!(std::fs::read_to_string(at(work)).unwrap(), "\"went on here\"\n", "{command}: this folder's own conversation is never replaced");
            bring("c-none");
            assert_eq!(std::fs::read_dir(at(work).parent().unwrap()).unwrap().count(), 1, "{command}: nothing else is left in the folder");
        }
        daemon.stop();
    }

    #[test]
    fn carry_transcripts_moves_the_transcript_of_every_agent_of_each_chat() {
        let root = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(root.path());
        let inner = &daemon.inner;
        let claude_store = Agent::Claude.adapter().store(inner).unwrap();
        let pi_store = Agent::Pi.adapter().store(inner).unwrap();
        let (from, to) = (root.path().join("old"), root.path().join("new"));
        let claude_file = claude_store.folder(&from).unwrap().join("c-9.jsonl");
        let pi_file = pi_store.folder(&from).unwrap().join("2026-12-01T00-00-00Z_p-9.jsonl");
        for file in [&claude_file, &pi_file] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "{}\n").unwrap();
        }
        let chat = sessions::new_session("s-1".into(), "n".into(), from.to_string_lossy().into_owned(), String::new(), false, Default::default(), ktrlr_kernel::Timestamp(1));
        inner.state().sessions.save(&chat).unwrap();
        for (name, id) in [("claude", Some("c-9")), ("pi", Some("p-9")), ("codex", None)] {
            let mut row = agent_rows::new_row("s-1", name, name, identity_of(name).as_ref(), AgentView::Terminal);
            row.conversation = id.map(str::to_owned);
            inner.state().sessions.upsert_agent(&row).unwrap();
        }
        carry_transcripts(inner, &[chat], &from, &to).unwrap();
        assert!(claude_store.folder(&to).unwrap().join("c-9.jsonl").is_file() && !claude_file.exists(), "the first agent's transcript moved");
        assert!(pi_store.folder(&to).unwrap().join("2026-12-01T00-00-00Z_p-9.jsonl").is_file() && !pi_file.exists(), "so did the second agent's");
    }

    #[test]
    fn an_agent_holds_its_own_conversation_and_the_ids_the_others_hold_are_not_its_to_take() {
        let mut claude = agent_rows::new_row("s-1", "claude", "claude", None, AgentView::Terminal);
        claude.conversation = Some("main-id".into());
        let mut pi = agent_rows::new_row("s-1", "pi", "pi", None, AgentView::Conversation);
        pi.conversation = Some("pi-id".into());
        let mut closed = agent_rows::new_row("s-1", "pi-2", "pi", None, AgentView::Terminal);
        closed.conversation = Some("old-id".into());
        closed.state = AgentState::Closed;
        let rows = [claude, pi, closed, agent_rows::new_row("s-1", "codex", "codex", None, AgentView::Terminal)];
        assert_eq!(held_ids(&rows, &ConvKey::new("s-1", "pi")), ["main-id", "old-id"], "a closed agent still holds its conversation");
        assert_eq!(held_ids(&rows, &ConvKey::new("s-1", "claude")), ["pi-id", "old-id"]);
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
        let mut nested = item(ItemKind::Tool, false, tool("Read", json!({"file_path": "/w/a.rs"}), ToolStatus::Running));
        nested.tool.as_mut().unwrap().nested_in = Some("call".into());
        assert_eq!(working(&[nested, item(ItemKind::User, false, None)]).as_deref(), Some("Reading a.rs"), "a tool goes on calling others after a message");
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

    #[test]
    fn an_extension_that_makes_a_key_each_time_fills_only_so_many_places() {
        let status = |n: usize, text: &str| ExtensionUi::Status { key: format!("k{n}"), text: Some(text.into()) };
        let mut conversation = Conversation::default();
        assert!(conversation.show_extension_ui((0..MAX_EXTENSION_TEXTS).map(|n| status(n, "a")).collect()));
        assert!(!conversation.show_extension_ui(vec![status(MAX_EXTENSION_TEXTS, "a")]));
        assert!(conversation.show_extension_ui(vec![status(0, "b")]), "one that shows still changes");
        assert_eq!((conversation.statuses.len(), conversation.statuses["k0"].as_str()), (MAX_EXTENSION_TEXTS, "b"));
    }

    #[test]
    fn a_message_not_sent_stands_after_the_history_whose_tools_have_times() {
        let timed = |kind, at| Item { started_at: Some(at), ..item(kind, false, None) };
        let mut conversation = Conversation { not_sent: vec![timed(ItemKind::Assistant, 50)], ..Conversation::default() };
        conversation.transcript.items = vec![item(ItemKind::User, false, None), timed(ItemKind::Tool, 100), item(ItemKind::Assistant, false, None), timed(ItemKind::User, 200)];
        assert_eq!(conversation.items().iter().map(|i| i.started_at).collect::<Vec<_>>(), [None, Some(100), None, Some(50), Some(200)], "not inside the turn of an old tool call");
    }

    #[test]
    fn an_unsent_message_is_in_the_record_only_with_a_time_since_its_send() {
        let said = |id: &str, sent| Item { text: "go on".into(), started_at: sent, ..adapter::item(id, ItemKind::User) };
        let left = |unsent: &[(&str, u64)], recorded: &[Option<u64>]| {
            let mut conversation = Conversation { not_sent: unsent.iter().map(|(id, at)| said(id, Some(*at))).collect(), ..Conversation::default() };
            let mut record = Transcript::default();
            for (n, at) in recorded.iter().enumerate() {
                let id = format!("r{n}");
                record.entry(&id, || said(&id, None));
                record.recorded_at.extend(at.map(|at| (id, at)));
            }
            conversation.take_recorded(&record);
            conversation.not_sent.into_iter().map(|item| item.id).collect::<Vec<_>>()
        };
        assert!(left(&[("a", 10)], &[Some(10)]).is_empty());
        assert_eq!(left(&[("a", 10)], &[Some(9)]), ["a"], "an earlier message with the same words");
        assert_eq!(left(&[("a", 10)], &[None]), ["a"], "nothing tells when");
        assert_eq!(left(&[("a", 10), ("b", 20)], &[Some(5), Some(12)]), ["b"], "each stands for one message");
    }

    #[test]
    fn a_nested_call_after_a_message_of_this_turn_that_was_not_sent_waits_for_the_whole_list() {
        let held = |unsent_at: u64| {
            let unsent = Item { started_at: Some(unsent_at), ..adapter::item("m", ItemKind::User) };
            let mut conversation = Conversation { not_sent: vec![unsent], turn_started_at: Some(10), ..Conversation::default() };
            conversation.transcript.entry("a", || adapter::item("a", ItemKind::Tool));
            conversation.transcript.nest(adapter::item("a/1", ItemKind::Tool), "a");
            conversation.hold_unplaced();
            conversation.unplaced
        };
        assert_eq!(held(20), HashSet::from(["a/1".to_owned()]));
        assert!(held(5).is_empty(), "a message of an earlier turn stands before the caller");
    }

    #[test]
    fn a_command_of_this_turn_that_was_not_sent_holds_the_nested_calls_after_it() {
        let call = |id: &str, at| Item { started_at: Some(at), ..adapter::item(id, ItemKind::Tool) };
        let row = Item { started_at: Some(20), ..adapter::item("m", ItemKind::Event) };
        let pending = Pending { id: "m".into(), began: false, draft: Draft { text: "/skill:deploy".into(), ..Draft::default() }, runs: Vec::new(), way: Way::Held };
        let mut conversation = Conversation { pending: vec![pending], turn_started_at: Some(10), ..Conversation::default() };
        conversation.transcript.entry("a", || call("a", 11));
        conversation.transcript.entry("m", || row);
        conversation.give_back("cut", |_| true);
        conversation.transcript.nest(call("a/1", 30), "a");
        conversation.hold_unplaced();
        let shown: Vec<String> = conversation.items().into_iter().map(|item| item.id).collect();
        assert_eq!(shown, ["a", "a/1", "m"].map(str::to_owned), "the list has the message after the call");
        assert!(conversation.unplaced.contains("a/1"), "a client shows the message first, so the call waits for the list");
    }

    #[test]
    fn a_whole_list_waits_longer_when_it_is_big_or_when_guests_follow() {
        assert_eq!(list_pause(40_000, false), PLACED_PUBLISH);
        assert_eq!(list_pause(8 * PLACED_BYTES_PER_SEC, false), Duration::from_secs(8));
        let a_guest_takes = Duration::from_secs(1) / crate::share::guest::GuestTiming::default().snapshots_per_sec as u32;
        assert!(list_pause(0, true) > a_guest_takes, "the guest would fall behind");
    }

    #[test]
    fn a_message_not_sent_does_not_part_a_call_from_the_calls_it_made() {
        let call = |id: &str, at, caller: Option<&str>| {
            let made = ToolCall { nested_in: caller.map(str::to_owned), ..ToolCall::default() };
            Item { started_at: Some(at), tool: Some(made), ..adapter::item(id, ItemKind::Tool) }
        };
        let unsent = Item { started_at: Some(2), ..adapter::item("m", ItemKind::User) };
        let mut conversation = Conversation { not_sent: vec![unsent], ..Conversation::default() };
        conversation.transcript.items = vec![call("a", 1, None), call("a/1", 3, Some("a")), call("b", 4, None)];
        assert_eq!(conversation.items().iter().map(|i| i.id.clone()).collect::<Vec<_>>(), ["a", "a/1", "m", "b"]);
    }

    #[test]
    fn a_replay_takes_the_records_own_time_then_the_noted_one_then_the_agents_last_write() {
        let bare = json!({"type": "tool_execution_start"});
        let mut clock = ReplayClock { newest: 10, ..ReplayClock::default() };
        assert_eq!(clock.at(&bare), 10, "no daemon kept a time: the newest one so far");
        clock.noted = Some(20);
        assert_eq!((clock.at(&bare), clock.at(&bare)), (20, 20), "a noted time is one record's, and the next is no older");
        clock.last_write = Some(50);
        assert_eq!(clock.at(&bare), 50, "no daemon saw this one");

        let mut dated = ReplayClock { newest: 10, last_write: Some(50), dated: true, ..ReplayClock::default() };
        assert_eq!(dated.at(&json!({"timestamp": "1970-01-01T00:00:00.030Z"})), 30);
        assert_eq!(dated.at(&bare), 30, "among records with a time, one no daemon saw takes the record before");
        dated.noted = Some(99);
        assert_eq!(dated.at(&bare), 99, "one a daemon saw takes the time it saw it");
    }

    #[test]
    fn a_subagent_starts_and_ends_on_its_own_clock_inside_its_call() {
        let child = |status| Subagent { status, ..Subagent::default() };
        let mut call = item(ItemKind::Tool, false, tool("subagent", json!({}), ToolStatus::Running));
        let set = |call: &mut Item, at: usize, status| call.tool.as_mut().unwrap().subagents[at].status = status;
        call.tool.as_mut().unwrap().subagents = vec![child(SubagentStatus::Running), child(SubagentStatus::Queued)];
        stamp(&mut call, 10);
        set(&mut call, 0, SubagentStatus::Done);
        set(&mut call, 1, SubagentStatus::Running);
        stamp(&mut call, 20);
        set(&mut call, 1, SubagentStatus::Failed);
        stamp(&mut call, 30);
        let times: Vec<_> = call.tool.unwrap().subagents.iter().map(|s| (s.started_at, s.ended_at)).collect();
        assert_eq!(times, [(Some(10), Some(20)), (Some(20), Some(30))]);
    }

    #[test]
    fn a_replaying_conversation_shows_an_approval_it_has_not_reached_as_settled() {
        let mut conversation = Conversation { replaying: true, status: ConversationStatus::Blocked, turn_started_at: Some(1), ..Conversation::default() };
        let asking = item(ItemKind::Tool, false, Some(ToolCall { request: Some("102".into()), ..tool("Shell", json!({"command": "touch 2"}), ToolStatus::Asking).unwrap() }));
        conversation.transcript.entry("x-2", || Item { id: "x-2".into(), ..asking });
        assert!(!conversation.is_in_known_turn(), "the turn can be over by now");
        let view = replay_view(&conversation);
        assert_eq!(view.status, ConversationStatus::Working, "a replayed approval does not block the turn yet");
        let call = view.items[0].tool.as_ref().expect("the call");
        assert_eq!((call.status, call.request.clone()), (ToolStatus::Running, None), "the replay shows no open approval");
        assert_eq!(conversation.transcript.get("x-2").and_then(|i| i.tool.as_ref()).map(|t| t.status), Some(ToolStatus::Asking), "the transcript keeps the approval until the replay ends");
        conversation.turn_started_at = None;
        let view = replay_view(&conversation);
        assert_eq!((view.status, view.activity), (ConversationStatus::Idle, None), "no turn waits for it");
        assert!(!share_status(ConversationStatus::Blocked, None).session_status().is_some_and(|word| word != "idle"), "a guest sees no turn either");
        assert_eq!(share_status(ConversationStatus::Blocked, Some(1)), ConversationStatus::Blocked);
    }

    /// A daemon that starts again replays a message sent under an open question, and gives it back when pi never got it.
    #[test]
    fn a_replayed_message_that_never_went_out_leaves_the_question_it_was_sent_under_open() {
        for gone in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let daemon = crate::Daemon::open_for_test(dir.path());
            let key = ConvKey::new("s-1", "pi");
            {
                let mut state = daemon.inner.state();
                install_a_braked_conversation_that_cannot_steer(&mut state, &key, false);
                let conversation = state.conversations.by_key.get_mut(&key).unwrap();
                conversation.agent = Some(Agent::Pi);
                conversation.driver = Some(Box::new(pi::Fold::default()));
                (conversation.status, conversation.replaying) = (ConversationStatus::Blocked, true);
                conversation.asking.insert("d1".into(), json!({}));
            }
            let sent = Item { started_at: Some(7), text: "more".into(), ..adapter::item("m1", ItemKind::User) };
            restore_item(&daemon.inner, &key, 1, &sent, Some(&Draft { text: "more".into(), ..Draft::default() }));
            assert_eq!(daemon.inner.state().conversations.by_key[&key].status, ConversationStatus::Working);
            if gone {
                message_gone(&daemon.inner, &key, 1, "m1")
            } else {
                caught_up(&daemon.inner, &key, 1, &host::SentBefore::default())
            }
            let state = daemon.inner.state();
            let conversation = &state.conversations.by_key[&key];
            assert_eq!((conversation.status, conversation.turn_started_at), (ConversationStatus::Blocked, None), "gone: {gone}");
        }
    }

    /// The turn of the message that the agent never got still reads as running when the snapshot is due, and its own snapshot goes with it.
    #[cfg(unix)]
    #[test]
    fn a_held_message_begins_from_a_snapshot_when_the_replay_gives_back_the_one_before_it() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(dir.path());
        let key = ConvKey::new("s-1", "gemini");
        let folder = dir.path().join("checkout");
        std::fs::create_dir(&folder).unwrap();
        test_support::git(&folder, &["init", "-q"]);
        {
            let mut state = daemon.inner.state();
            install_a_braked_conversation_that_cannot_steer(&mut state, &key, false);
            let mut session = state.sessions.get("s-1").unwrap();
            session.path = folder.to_string_lossy().into_owned();
            state.sessions.save(&session).unwrap();
            state.conversations.by_key.get_mut(&key).unwrap().replaying = true;
        }
        let draft = |text: &str| Draft { text: text.into(), ..Draft::default() };
        restore_item(&daemon.inner, &key, 1, &Item { started_at: Some(7), text: "lost".into(), ..adapter::item("m1", ItemKind::User) }, Some(&draft("lost")));
        {
            let mut state = daemon.inner.state();
            let conversation = state.conversations.by_key.get_mut(&key).unwrap();
            assert!(conversation.driver.as_mut().unwrap().send("held", &Attachments::default()).is_empty(), "the fold holds it");
            conversation.pending.push(Pending { id: "m2".into(), began: false, draft: draft("held"), runs: Vec::new(), way: Way::Held });
        }
        caught_up(&daemon.inner, &key, 1, &host::SentBefore::default());
        let state = daemon.inner.state();
        let conversation = &state.conversations.by_key[&key];
        assert_eq!(conversation.status, ConversationStatus::Working);
        assert!(serde_json::to_value(&conversation.turns).unwrap()["open"]["from"].is_string(), "the snapshot is there when the message goes out");
    }

    #[cfg(unix)]
    fn owe_read_only(state: &mut State, key: &ConvKey, skip_mode: &str) {
        let skip = sessions::share_actions::ShareSkipRow {
            machine: sessions::LOCAL_MACHINE.into(),
            session: key.session.clone(),
            agent: key.agent.clone(),
            earlier_mode: Some("read-only".into()),
            earlier_live: "read-only".into(),
            skip_mode: skip_mode.into(),
            set_at: 1,
        };
        state.sessions.put_share_skip(&skip).unwrap();
    }

    /// The log of an agent that a crash left in its skip mode names the modes from before too. They are no news of the mode it is in.
    #[cfg(unix)]
    #[test]
    fn a_replayed_mode_does_not_settle_the_mode_an_agent_still_owes() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(dir.path());
        let key = ConvKey::new("s-1", "claude");
        {
            let mut state = daemon.inner.state();
            install_a_braked_conversation_that_cannot_steer(&mut state, &key, false);
            owe_read_only(&mut state, &key, "bypassPermissions");
            let conversation = state.conversations.by_key.get_mut(&key).unwrap();
            conversation.agent = Some(Agent::Claude);
            conversation.driver = Some(Box::new(claude::Fold::default()));
            conversation.replaying = true;
        }
        let reports = |mode: &str| apply(&daemon.inner, &key, 1, &json!({"type": "system", "subtype": "status", "permissionMode": mode}), || {});
        let stored = || agent_rows::row(&daemon.inner.state(), "s-1", "claude").unwrap().mode;
        reports("acceptEdits");
        reports("bypassPermissions");
        assert!(crate::share::skip::has_row(&daemon.inner.state(), &key), "the replay settled what the agent owes");
        assert_eq!(stored().as_deref(), Some("read-only"), "the mode it owes stays the stored one");

        caught_up(&daemon.inner, &key, 1, &host::SentBefore::default());
        reports("read-only");
        assert!(!crate::share::skip::has_row(&daemon.inner.state(), &key), "a live report settles it");
        assert_eq!(stored().as_deref(), Some("read-only"));
    }

    /// An idle agent says nothing after its replay, so no later record would run the switch.
    #[cfg(unix)]
    #[test]
    fn a_mode_switch_that_waited_for_a_replay_runs_when_the_replay_ends() {
        let dir = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(dir.path());
        let key = ConvKey::new("s-1", "codex");
        {
            let mut state = daemon.inner.state();
            install_a_braked_conversation_that_cannot_steer(&mut state, &key, false);
            owe_read_only(&mut state, &key, "full-access");
            state.conversations.by_key.get_mut(&key).unwrap().replaying = true;
        }
        crate::share::skip::restore_owed(&daemon.inner, &key);
        assert!(daemon.inner.state().conversations.by_key[&key].switch_at_turn_end, "the replay holds the switch");
        caught_up(&daemon.inner, &key, 1, &host::SentBefore::default());
        let state = daemon.inner.state();
        assert!(state.conversations.by_key[&key].process.is_none(), "the process in the skip mode ended");
        assert!(!crate::share::skip::has_row(&state, &key), "nothing is owed: the next launch reads the stored mode");
    }

    /// Only a turn that runs keeps an agent that stopped reading: a question left open has nothing to lose.
    #[cfg(unix)]
    #[test]
    fn an_agent_that_stopped_reading_ends_under_a_question_no_turn_asked_and_stays_while_a_turn_runs() {
        const SHORT: Limits = Limits { reads: Duration::from_millis(100), starts: Duration::from_millis(100), unread: Duration::from_millis(100) };
        for (sends, turn_runs) in [(true, false), (true, true), (false, false), (false, true)] {
            let dir = tempfile::tempdir().unwrap();
            let daemon = crate::Daemon::open_for_test(dir.path());
            let key = ConvKey::new("s-1", "pi");
            let (ours, _agents) = std::os::unix::net::UnixStream::pair().unwrap();
            let stdin = Arc::new(AgentInput::new(Pipe::new(ours).unwrap(), None, false, SHORT).unwrap());
            stdin.has_read();
            let stuck = stdin.push(&json!({ "image": "x".repeat(4 * 1024 * 1024) }), None);
            {
                let mut state = daemon.inner.state();
                install_a_braked_conversation_that_cannot_steer(&mut state, &key, false);
                let conversation = state.conversations.by_key.get_mut(&key).unwrap();
                conversation.agent = Some(Agent::Pi);
                conversation.driver = Some(Box::new(pi::Fold::default()));
                (conversation.status, conversation.turn_started_at) = (ConversationStatus::Blocked, turn_runs.then_some(7));
                conversation.asking.insert("d1".into(), json!({}));
                conversation.process.as_mut().unwrap().stdin = Arc::clone(&stdin);
                if sends {
                    conversation.pending.push(Pending { id: "m1".into(), began: false, draft: Draft { text: "look".into(), ..Draft::default() }, runs: Vec::new(), way: Way::Sent(stuck.clone()) });
                }
            }
            if sends {
                deliver_message(&daemon.inner, &key, "m1", &stdin, &[stuck], || {}).unwrap_err();
            } else {
                end_if_deaf(&daemon.inner, &key, 1, &stuck, &stdin);
            }
            let state = daemon.inner.state();
            let conversation = &state.conversations.by_key[&key];
            assert_eq!(conversation.process.is_some(), turn_runs, "sends: {sends}");
            assert_eq!(conversation.status, if turn_runs { ConversationStatus::Blocked } else { ConversationStatus::Stopped }, "sends: {sends}");
        }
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

    fn unread(messages: &[(&str, &str)]) -> Conversation {
        let message =
            |(id, text): &(&str, &str)| Unread { id: (*id).to_owned(), draft: Draft { text: (*text).to_owned(), ..Draft::default() }, runs: Vec::new(), verbatim: false, text: (*text).to_owned() };
        Conversation { unread: messages.iter().map(message).collect(), ..Conversation::default() }
    }

    fn handed_back(conversation: &mut Conversation, texts: &[&str]) -> Vec<(String, bool)> {
        let texts: Vec<String> = texts.iter().map(|text| (*text).to_owned()).collect();
        conversation.take_handed_back(&texts).into_iter().map(|back| (if back.not_queued.is_none() { back.message.id } else { back.message.draft.text }, back.not_queued.is_none())).collect()
    }

    fn known(ids: &[&str]) -> Vec<(String, bool)> {
        ids.iter().map(|id| ((*id).to_owned(), true)).collect()
    }

    #[test]
    fn a_refused_message_that_the_person_has_back_already_does_not_come_back_as_a_stray() {
        let back = unread(&[("a", "A")]).take_refused(vec!["A".into(), "B".into()]);
        assert_eq!(back.iter().map(|back| (back.message.id.as_str(), back.not_queued.is_none())).collect::<Vec<_>>(), [("a", true)]);
    }

    #[test]
    fn a_dropped_clear_leaves_no_conversation() {
        let mut conversation = Conversation { agent: Some(Agent::Claude), ..unread(&[("one", "one"), ("clear", "/clear")]) };
        conversation.leaving.sent("clear", "/clear");
        assert!(conversation.waits_to_leave());
        conversation.take_dropped(Dropped { messages: vec!["clear".into()], in_turn: true });
        assert!(!conversation.waits_to_leave());
    }

    #[test]
    fn a_stop_ends_the_turn_only_when_all_messages_are_dropped_before_it_began() {
        for (dropped, in_turn, over) in [(&["a", "b"][..], false, true), (&["b"], false, false), (&["a"], false, false), (&["a", "b"], true, false)] {
            let mut conversation = unread(&[("a", "A"), ("b", "B")]);
            conversation.status = ConversationStatus::Working;
            assert_eq!(conversation.take_dropped(Dropped { messages: known(dropped).into_iter().map(|(id, _)| id).collect(), in_turn }).1, over, "{dropped:?} {in_turn}");
        }
    }

    #[test]
    fn a_message_comes_back_by_its_whole_text_and_a_template_by_what_is_left() {
        let tidy = "Tidy the diff and leave no issue out.";
        assert_eq!(handed_back(&mut unread(&[("no", "no"), ("tidy", "/tidy")]), &[tidy]), known(&["tidy"]));
        assert_eq!(handed_back(&mut unread(&[("a", "A"), ("tidy", "/tidy"), ("b", "B")]), &["A", "B", tidy]), known(&["a", "tidy", "b"]), "pi can queue them in another order");
        assert_eq!(handed_back(&mut unread(&[("first", "again"), ("second", "again")]), &["again"]), known(&["second"]));
    }

    #[test]
    fn a_text_that_is_no_message_of_ours_is_told_apart_and_no_message_leaves_for_it() {
        let mut conversation = unread(&[("a", "A")]);
        assert_eq!(handed_back(&mut conversation, &["from an extension"]), [("from an extension".to_owned(), false)]);
        assert_eq!(conversation.unread.len(), 1);
    }

    #[test]
    fn a_message_the_agent_took_does_not_come_back() {
        let mut conversation = unread(&[("a", "A"), ("skill", "/skill:wrap ship it"), ("tidy", "/tidy")]);
        conversation.took("A");
        conversation.took("Tidy the diff.");
        conversation.took("<skill name=\"wrap\" location=\"l\">\nbody\n</skill>\n\nship it");
        assert!(conversation.unread.is_empty());
        let mut conversation = unread(&[("skill", "/skill:wrap ship it"), ("tidy", "/tidy")]);
        conversation.took("<skill name=\"wrap\" location=\"l\">\nbody\n</skill>\n\nship it");
        assert_eq!(handed_back(&mut conversation, &["Tidy the diff."]), known(&["tidy"]));
    }

    #[test]
    fn an_image_note_does_not_take_a_waiting_template() {
        let skill = "<skill name=\"wrap\" location=\"l\">\nbody\n</skill>\n\nship it";
        for (sent, shown) in [
            ("look", "look\n\n[Image: original 3000x2000, displayed at 2000x1333. Multiply coordinates by 1.50 to map to original image.]"),
            ("look", "look\n\n[Image converted from image/bmp to image/png.]\n[Image omitted: could not be resized below the inline image size limit.]"),
            ("/skill:wrap ship it", &format!("{skill}\n\n[Image: original 3000x2000, displayed at 2000x1333.]")),
        ] {
            let mut conversation = unread(&[("tidy", "/tidy"), ("img", sent)]);
            conversation.took(shown);
            assert_eq!(handed_back(&mut conversation, &["Tidy the diff."]), known(&["tidy"]), "{shown}");
            assert!(conversation.unread.is_empty(), "{shown}");
        }
    }

    #[test]
    fn a_process_that_ended_hands_no_message_back_later() {
        let mut conversation = unread(&[("tidy", "/tidy")]);
        conversation.end_with_process();
        assert_eq!(handed_back(&mut conversation, &["from the next process"]), [("from the next process".to_owned(), false)]);
    }

    #[cfg(unix)]
    fn idle_process() -> Process {
        let (ours, _agents) = std::os::unix::net::UnixStream::pair().unwrap();
        let stdin = Arc::new(AgentInput::new(Pipe::new(ours).unwrap(), None, false, Limits::both(Duration::from_secs(60))).unwrap());
        Process { stdin, child: None, pid: NO_SUCH_PID, generation: 1, run: "r".into(), host: None }
    }

    #[cfg(unix)]
    #[test]
    fn a_process_replaced_between_turns_hands_no_message_back_later() {
        let mut conversation = Conversation { process: Some(idle_process()), status: ConversationStatus::Idle, ..unread(&[("tidy", "/tidy")]) };
        assert!(conversation.take_process_between_turns().0.is_some());
        assert_eq!(handed_back(&mut conversation, &["from the next process"]), [("from the next process".to_owned(), false)]);
    }

    #[cfg(unix)]
    #[test]
    fn a_process_replaced_between_turns_gives_back_the_message_it_never_read() {
        let mut conversation = Conversation { process: Some(idle_process()), status: ConversationStatus::Idle, ..unread(&[("s", "stuck")]) };
        conversation.pending.push(Pending { id: "s".into(), began: false, draft: Draft { text: "stuck".into(), ..Draft::default() }, runs: Vec::new(), way: Way::Held });
        let (_, changed) = conversation.take_process_between_turns();
        assert!(changed && conversation.pending.is_empty());
        assert_eq!(conversation.not_sent.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(), ["s"]);
        assert!(conversation.transcript.items.iter().all(|item| item.kind != ItemKind::Event), "no turn was cut off");
    }

    #[cfg(unix)]
    #[test]
    fn a_process_replaced_between_turns_takes_what_only_it_could_report() {
        let mut conversation = Conversation { process: Some(idle_process()), status: ConversationStatus::Idle, ..Conversation::default() };
        let ended = ToolCall { name: "subagent".into(), status: ToolStatus::Done, ..ToolCall::default() };
        conversation.transcript.entry("c", || Item { tool: Some(ended), ..adapter::item("c", ItemKind::Tool) });
        let report = json!({"version": 1, "call": "c", "subagents": [{"id": "s", "status": "running"}]});
        pi::background::widget(&mut conversation.transcript, &json!({"widgetKey": "ktrlr-subagents", "widgetLines": [format!("KTRLR_SUBAGENTS_JSON:{report}")]}));
        assert!(pi::background::at_work(&conversation.transcript));
        assert!(conversation.take_process_between_turns().1);
        assert!(!pi::background::at_work(&conversation.transcript));
    }

    #[test]
    fn a_message_given_back_as_not_sent_does_not_come_back_twice() {
        let mut conversation = unread(&[("s", "stuck")]);
        conversation.pending.push(Pending { id: "s".into(), began: false, draft: Draft { text: "stuck".into(), ..Draft::default() }, runs: Vec::new(), way: Way::Held });
        assert!(conversation.give_back("r", |_| true));
        assert!(conversation.unread.is_empty());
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
    fn a_process_that_ends_takes_the_subagents_of_its_open_calls_with_it() {
        let mut conversation = cut_off_conversation();
        conversation.transcript.get_mut("running").and_then(|i| i.tool.as_mut()).unwrap().subagents = vec![Subagent { status: SubagentStatus::Done, ..Subagent::default() }, Subagent::default()];
        conversation.end_cut_off_turn(ConversationStatus::Working, 50);
        let children = &conversation.transcript.get("running").and_then(|i| i.tool.as_ref()).unwrap().subagents;
        assert_eq!(children.iter().map(|s| (s.status, s.ended_at)).collect::<Vec<_>>(), [(SubagentStatus::Done, Some(50)), (SubagentStatus::Lost, Some(50))]);
    }

    #[test]
    fn a_process_that_ends_between_turns_adds_no_mark_and_a_settled_feed_is_left_alone() {
        let mut conversation = cut_off_conversation();
        assert!(conversation.end_cut_off_turn(ConversationStatus::Idle, 50));
        assert!(conversation.transcript.items.iter().all(|i| i.kind != ItemKind::Event), "an idle agent was in no turn");
        assert!(!conversation.end_cut_off_turn(ConversationStatus::Idle, 60), "a second end finds nothing open");
    }
}
