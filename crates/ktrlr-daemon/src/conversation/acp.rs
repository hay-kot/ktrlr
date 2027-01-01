//! Agents that speak the Agent Client Protocol (ACP v1, agentclientprotocol.com) over stdio: one adapter for every
//! agent without a native one. An agent is a row of `PROGRAMS`; the fold speaks the protocol for all of them.
//!
//! The client advertises neither file system nor terminals, so the agent reads, writes and runs commands itself on its
//! own machine, as it does in its terminal. It does advertise form elicitation (`elicitation/create`): the agent's
//! questions show as the conversation's question card, as an `ask_person` tool item, and the answer goes back as the
//! form's content. URL elicitation is not advertised. The fold reads the few v1 shapes it needs from the records and ignores
//! update kinds it does not know, as the spec requires.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::sync::Arc;

use ktrlr_proto::RpcError;
use serde_json::{Value, json};

use super::adapter::{self, AgentAdapter, Fold as FoldApi, MAX_OUTPUT, clip, settle};
use super::attachments::Attachments;
use super::on_record::{self, OnRecord, Values};
use super::store::TranscriptStore;
use super::{ModelNews, Refused, RefusedPick, Settings, Signal, Slot, Transcript};
use crate::Inner;
use ktrlr_ops::agent::conversation::{CommandChoice, Item, ItemKind, ModeInfo, ModelChoice, QUESTION_TOOL, Steer, TodoStep, ToolCall, ToolKind, ToolStatus};

/// The protocol version the fold speaks.
const PROTOCOL_VERSION: u64 = 1;

/// ACP's `auth_required` error code: the agent needs a login before it opens a session or answers a prompt.
const AUTH_REQUIRED: i64 = -32000;
/// The spec's own message for it, which tells the person nothing more.
const AUTH_REQUIRED_MESSAGE: &str = "authentication required";

/// One ACP agent program: how its CLI enters ACP mode and how its terminal resumes a conversation.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Program {
    /// The program's name, as a session's command starts and the views name it.
    pub(crate) name: &'static str,
    /// Words that put the CLI in ACP mode, put right after the program word (`gemini --acp`, `opencode acp`).
    pub(crate) acp_args: &'static [&'static str],
    /// The terminal's flag that resumes a conversation by id. None: the terminal starts a new one.
    pub(crate) resume_flag: Option<&'static str>,
    /// Whether `session/load` is known to answer with the mode, model and effort of the conversation's last message, also one from the terminal.
    pub(crate) reopens_as_left: bool,
}

/// The agents that get the conversation view through ACP. claude, codex and pi keep their native adapters: claude's
/// ACP bridge wraps the Agent SDK, not the CLI under the person's login, and the native ones show more.
pub(crate) const PROGRAMS: &[Program] = &[
    Program { name: "gemini", acp_args: &["--acp"], resume_flag: Some("--resume"), reopens_as_left: false },
    Program { name: "copilot", acp_args: &["--acp"], resume_flag: Some("--resume"), reopens_as_left: false },
    Program { name: "opencode", acp_args: &["acp"], resume_flag: Some("--session"), reopens_as_left: true },
];

pub(crate) fn named(program: &str) -> Option<&'static Program> {
    PROGRAMS.iter().find(|p| p.name == program)
}

impl Program {
    /// `line` without its resume flag and value: ktrlr picks the conversation itself.
    pub(super) fn without_resume_flags(&self, line: &str) -> String {
        let (words, drop) = self.resume_words(line);
        super::cut_words(line, &words, &drop)
    }

    /// The fold of a process for `slot`, with what it needs to open its session: also for one an earlier daemon started and did not get to open.
    fn new_fold(&self, inner: &Arc<Inner>, slot: &Slot, settings: &Settings) -> Fold {
        let mut fold = Fold::new(self.name, slot.conversation().map(str::to_owned), &slot.session.path);
        fold.wanted = Wanted { mode: settings.mode.map(str::to_owned), model: settings.model.map(str::to_owned), effort: settings.effort.map(str::to_owned) };
        if self.reopens_as_left {
            fold.gave_way = on_record::gave_way(inner, &slot.key, slot.conversation());
        }
        fold.mcp_servers = mcp_servers(inner, slot.identity.as_ref().map_or(self.name, |identity| &identity.driver), self.name, &slot.session.id, slot.agent_name());
        fold
    }

    /// `command` in ACP mode: the ACP words right after the program word, the person's other flags kept.
    pub(super) fn acp_line(&self, command: &str) -> String {
        let words = super::shell_word_ranges(command);
        let Some(first) = words.first() else { return command.to_owned() };
        format!("{} {}{}", &command[..first.end], self.acp_args.join(" "), &command[first.end..])
    }
}

impl AgentAdapter for Program {
    fn name(&self) -> &'static str {
        self.name
    }

    /// ACP's tool kinds, which the fold puts in the tool's name.
    fn tool_kind(&self, name: &str) -> Option<ToolKind> {
        Some(match name.to_ascii_lowercase().as_str() {
            "execute" => ToolKind::Shell,
            "read" => ToolKind::Read,
            "edit" | "delete" | "move" => ToolKind::Edit,
            "search" => ToolKind::Grep,
            "fetch" => ToolKind::Web,
            PLAN_TOOL => ToolKind::Todo,
            _ => return None,
        })
    }

    fn todos(&self, name: &str, input: &Value) -> Vec<TodoStep> {
        if name != PLAN_TOOL {
            return Vec::new();
        }
        adapter::todo_steps(input)
    }

    /// Models and effort go over the protocol, not the command line.
    fn with_choice(&self, line: &str, _model: Option<&str>, _effort: Option<&str>) -> String {
        line.to_owned()
    }

    fn command_choice(&self, _command: &str) -> (Option<String>, Option<String>) {
        (None, None)
    }

    /// The program's resume flag and its value.
    fn resume_words(&self, line: &str) -> (Vec<Range<usize>>, Vec<bool>) {
        let words = super::shell_word_ranges(line);
        let mut drop = vec![false; words.len()];
        let Some(flag) = self.resume_flag else { return (words, drop) };
        let mut i = 0;
        while i < words.len() {
            let word = &line[words[i].clone()];
            if word == "--" {
                break;
            }
            if word == flag {
                drop[i] = true;
                if words.get(i + 1).is_some_and(|w| !line[w.clone()].starts_with('-')) {
                    drop[i + 1] = true;
                    i += 1;
                }
            } else if word.strip_prefix(flag).is_some_and(|rest| rest.starts_with('=')) {
                drop[i] = true;
            }
            i += 1;
        }
        (words, drop)
    }

    fn terminal_line(&self, line: &str, id: &str) -> String {
        let line = self.without_resume_flags(line);
        match self.resume_flag {
            Some(flag) => format!("{line} {flag} {id}"),
            None => line,
        }
    }

    /// `session/set_mode` or the agent's config option switches a running agent.
    fn sets_mode_live(&self) -> bool {
        true
    }

    /// ACP's answers have no place for a mode, so the daemon sets it right after the answer.
    fn takes_mode_with_answer(&self) -> bool {
        false
    }

    /// The agent picks the session id in its `session/new` answer, and a session holds no other: ktrlr gives an ACP
    /// agent no id up front and finds none on disk. So the id it holds is the agent's own, and its terminal and its
    /// `session/load` resume it. An agent that lost it answers `session/load` with an error, and the fold opens a new
    /// conversation. Without its login an agent cannot tell, so `auth_required` opens none.
    fn names_own_thread(&self) -> bool {
        false
    }

    /// An ACP agent keeps no transcript ktrlr reads; `session/load` replays it through the process.
    fn store(&self, _inner: &Inner) -> Option<Box<dyn TranscriptStore>> {
        None
    }

    /// Only the agent's process replays the earlier turns, so a read without it has none to give.
    fn reads_history(&self) -> bool {
        false
    }

    fn read_history(&self, _inner: &Arc<Inner>, _slot: &Slot) -> Result<Transcript, String> {
        Ok(Transcript::default())
    }

    fn runs_hosted(&self) -> bool {
        true
    }

    /// A fold whose own request ids no earlier daemon of this process used. Whether that daemon opened a new session
    /// or loaded one comes from the requests it sent (`replay_sent`), not from the id the session holds now: a fresh
    /// session takes the agent's id once `session/new` answers. The mode, model and effort wait for the end of the replay,
    /// which tells whether that daemon asked for them and whether the agent changed them since (`Fold::caught_up`).
    fn reattach_fold(&self, inner: &Arc<Inner>, slot: &Slot, settings: &Settings) -> Result<Box<dyn FoldApi>, RpcError> {
        let mut fold = self.new_fold(inner, slot, settings);
        fold.next = adapter::reattach_ids();
        fold.catching_up = true;
        Ok(Box::new(fold))
    }

    fn launch(&self, inner: &Arc<Inner>, slot: &Slot, settings: &Settings) -> Result<(String, Box<dyn FoldApi>), RpcError> {
        let command = self.with_settings(&super::protocol_command(inner, slot, self.name)?, settings, true);
        let command = self.without_resume_flags(&command);
        let mut fold = self.new_fold(inner, slot, settings);
        let line = self.acp_line(&command);
        fold.known = Some((inner.acp_capabilities.clone(), line.clone()));
        Ok((line, Box::new(fold)))
    }
}

/// What ktrlr says in `initialize`, for a conversation and for a history probe alike.
pub(super) fn initialize_params() -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false, "elicitation": { "form": {} } },
        "clientInfo": { "name": "ktrlr", "version": env!("CARGO_PKG_VERSION") },
    })
}

/// The tool name of the plan item: ACP's plan is no tool call, but the app draws a Todo tool as a checklist.
const PLAN_TOOL: &str = "plan";

/// The text item the next chunk of its kind and message grows.
struct Open {
    kind: ItemKind,
    id: String,
    message: Option<String>,
}

/// What a reply of ours answers.
enum Pending {
    Initialize,
    New,
    Load,
    /// A prompt, and the settings in effect when it went out, which the agent files with it. A command files none.
    Prompt {
        command: bool,
        values: Values,
    },
    /// `session/set_mode` to this mode, or the same through the config option that holds the modes.
    Mode(String),
    /// `session/set_config_option` of this option to this value.
    Option {
        id: String,
        value: String,
    },
}

/// What the session asks of the agent once its session is open: the mode, model and effort it had.
#[derive(Default)]
struct Wanted {
    mode: Option<String>,
    model: Option<String>,
    effort: Option<String>,
}

/// The agent's config options that ktrlr shows: the mode, the model and the effort (ACP's `thought_level`), by option id.
#[derive(Default)]
struct Options {
    /// The option that holds the agent's modes, for an agent that sends no `modes` (OpenCode).
    mode: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    current_model: Option<String>,
    current_effort: Option<String>,
    /// The options whose current value is one that a person picked. The agent's own default is not for the row.
    taken: Vec<String>,
}

/// ktrl's MCP server for the session, when this machine's wiring turns MCP on for the agent's `driver`: ACP takes MCP
/// servers in `session/new`, not on the command line.
fn mcp_servers(inner: &Arc<Inner>, driver: &str, program: &str, session: &str, agent: &str) -> Value {
    let registry = inner.agent_drivers.registry();
    let on = crate::agents::wiring_in_use(&crate::lock(&inner.config), &registry, driver, program).mcp;
    let Some(ktrl) = std::env::current_exe().ok().filter(|_| on) else { return json!([]) };
    let id = format!("{}/{session}", inner.machines.machine_id);
    json!([{ "name": "ktrl", "command": ktrl, "args": ["mcp"], "env": [{ "name": "KTRLR_SESSION", "value": id }, { "name": crate::agent_sessions::AGENT_ENV, "value": agent }] }])
}

/// One ACP agent process: the requests it owes answers to, its session and the text item its chunks grow.
pub(crate) struct Fold {
    agent: &'static str,
    next: u64,
    pending: HashMap<u64, Pending>,
    cwd: String,
    /// The session to load, until the agent answers.
    resume: Option<String>,
    session: Option<String>,
    /// Messages sent before the session exists, or while its history still replays.
    queued: Vec<(String, Attachments)>,
    loading: bool,
    /// What the view held before `session/load`, whose replay replaces it. It comes back when the process
    /// ends before a session is open (`take_unloaded`).
    before_load: Option<Transcript>,
    /// Numbers the text items. v1 chunks need carry no message id, so a run of chunks of one kind is one item, unless
    /// the agent names the message (opencode does) and the name changes.
    turn: u64,
    pieces: u64,
    open: Option<Open>,
    /// How the agent says to log in, from `initialize`'s `authMethods`, for an `auth_required` error.
    login: Option<String>,
    /// The plan item of the turn it belongs to.
    plan: Option<(u64, String)>,
    /// The requests the agent waits on, by tool: the response an interrupt sends for each (a permission's
    /// `cancelled` outcome, an elicitation's `cancel` action).
    asking: HashMap<String, Value>,
    wanted: Wanted,
    /// What the person picked before the session opened. Unlike `wanted`, nothing in a replay is newer.
    picked: Wanted,
    /// The config options that an earlier daemon asked for at the answer that opened the session.
    asked_options: Vec<String>,
    /// A replay is under way, so `wanted` stays until its end.
    catching_up: bool,
    options: Options,
    /// The modes the agent offers, by id.
    modes: Vec<String>,
    current_mode: Option<String>,
    mcp_servers: Value,
    news: ModelNews,
    /// The settings the agent has on record, as far as known, and what `take_on_record` last told of them.
    on_record: Values,
    told_on_record: Option<OnRecord>,
    /// The row's settings that gave way to the terminal's, until the session is open.
    gave_way: Values,
    /// Where to report what `initialize` says the agent can do: the daemon's cache and the command line this process ran.
    known: Option<(super::acp_list::CapabilityCache, String)>,
}

impl Fold {
    pub(crate) fn new(agent: &'static str, resume: Option<String>, cwd: &str) -> Self {
        Fold {
            agent,
            next: 1,
            pending: HashMap::new(),
            cwd: cwd.to_owned(),
            resume,
            session: None,
            queued: Vec::new(),
            loading: false,
            before_load: None,
            turn: 0,
            pieces: 0,
            open: None,
            login: None,
            plan: None,
            asking: HashMap::new(),
            wanted: Wanted::default(),
            picked: Wanted::default(),
            asked_options: Vec::new(),
            catching_up: false,
            options: Options::default(),
            modes: Vec::new(),
            current_mode: None,
            mcp_servers: json!([]),
            news: ModelNews::default(),
            on_record: Values::default(),
            told_on_record: None,
            gave_way: Values::default(),
            known: None,
        }
    }

    fn request(&mut self, method: &str, params: Value, pending: Pending) -> Value {
        let id = self.next;
        self.next += 1;
        self.pending.insert(id, pending);
        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
    }

    fn new_session(&mut self) -> Value {
        // It has nothing of what the terminal left, so what gave way to that is wanted after all.
        let gave_way = self.gave_way.clone();
        for (wanted, gave_way) in [(&mut self.wanted.mode, gave_way.mode), (&mut self.wanted.model, gave_way.model), (&mut self.wanted.effort, gave_way.effort)] {
            *wanted = wanted.take().or(gave_way);
        }
        self.request("session/new", json!({ "cwd": self.cwd, "mcpServers": self.mcp_servers }), Pending::New)
    }

    fn prompt(&mut self, session: &str, text: &str, attachments: &Attachments) -> Value {
        self.turn += 1;
        self.open = None;
        let mut prompt = vec![json!({ "type": "text", "text": text })];
        for path in attachments.images.iter().chain(&attachments.files) {
            let name = std::path::Path::new(path).file_name().map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned());
            prompt.push(json!({ "type": "resource_link", "uri": format!("file://{path}"), "name": name }));
        }
        let pending = self.prompts(text, self.next);
        self.request("session/prompt", json!({ "sessionId": session, "prompt": prompt }), pending)
    }

    /// The prompt `text` goes out as request `id`. Until its answer the agent may have filed its settings or not.
    fn prompts(&mut self, text: &str, id: u64) -> Pending {
        let command = text.trim_start().starts_with('/');
        // A command of the person's own can name a mode and a model, so after one nothing is known.
        let values = if command { Values::default() } else { self.in_effect(id) };
        self.on_record.keep_same(&values);
        Pending::Prompt { command, values }
    }

    /// The settings the agent runs request `id` with: those asked for before it, else the ones it has.
    fn in_effect(&self, id: u64) -> Values {
        let asked = |option: &Option<String>, is_mode: bool| {
            let earlier = self.pending.iter().filter(|(at, _)| **at < id);
            let values = earlier.filter_map(|(at, pending)| match pending {
                Pending::Mode(value) if is_mode => Some((at, value)),
                Pending::Option { id, value } if option.as_ref() == Some(id) => Some((at, value)),
                _ => None,
            });
            values.max_by_key(|(at, _)| **at).map(|(_, value)| value.clone())
        };
        Values {
            mode: asked(&self.options.mode, true).or_else(|| self.current_mode.clone()),
            model: asked(&self.options.model, false).or_else(|| self.options.current_model.clone()),
            effort: asked(&self.options.effort, false).or_else(|| self.options.current_effort.clone()),
        }
    }

    fn current(&self) -> Values {
        Values { mode: self.current_mode.clone(), model: self.options.current_model.clone(), effort: self.options.current_effort.clone() }
    }

    /// Each list of settings the agent has or will have on record.
    fn filed(&mut self) -> impl Iterator<Item = &mut Values> {
        let prompts = self.pending.values_mut().filter_map(|pending| match pending {
            Pending::Prompt { values, .. } => Some(values),
            _ => None,
        });
        prompts.chain([&mut self.on_record])
    }

    /// The agent moved from `before` to what it has now without a request's answer. Whether it filed that is not known.
    fn moved_from(&mut self, before: &Values) {
        let now = self.current();
        for filed in self.filed() {
            for ((value, was), is) in filed.each_mut().into_iter().zip(before.each()).zip(now.each()) {
                value.take_if(|value| was != is && is.as_ref() != Some(value));
            }
        }
    }

    /// The options in the answer to a pick. Another one can have moved with it, as an effort does that the new model does not have.
    fn read_answer(&mut self, options: &Value) {
        let before = self.current();
        self.read_options(options);
        self.moved_from(&before);
    }

    /// The agent never had `refused`, so it filed something else with a prompt that went out after that request.
    fn never_had(&mut self, refused: &Values) {
        for filed in self.filed() {
            for (value, refused) in filed.each_mut().into_iter().zip(refused.each()) {
                value.take_if(|value| refused.as_ref() == Some(value));
            }
        }
    }

    /// The session is open and its history in: the session's mode, model and effort go to the agent, then the
    /// messages that waited for it. `result` is the answer to `session/new` or `session/load`.
    fn opened(&mut self, items: &mut Transcript, session: String, result: &Value) -> (Signal, Vec<Value>) {
        self.loading = false;
        self.before_load = None;
        self.open = None;
        for item in &mut items.items {
            settle(item);
        }
        self.session = Some(session.clone());
        self.read_modes(&result["modes"]);
        self.read_options(&result["configOptions"]);
        self.on_record = self.current();
        // In a replay a prompt can come before this answer, which tells the options that its settings are in.
        let prompts: Vec<(u64, Values)> = self.pending.iter().filter(|(_, p)| matches!(p, Pending::Prompt { command: false, .. })).map(|(id, _)| (*id, self.in_effect(*id))).collect();
        for (id, in_effect) in prompts {
            if let Some(Pending::Prompt { values, .. }) = self.pending.get_mut(&id) {
                *values = in_effect;
            }
        }
        for pending in self.pending.values() {
            if let Pending::Prompt { values, .. } = pending {
                self.on_record.keep_same(values);
            }
        }
        let now = self.current();
        let gave_way = std::mem::take(&mut self.gave_way);
        self.news.after_terminal = Values {
            mode: gave_way.mode.and(self.wanted.mode.clone().or(now.mode)),
            model: gave_way.model.and(self.wanted.model.clone().or(now.model)),
            effort: gave_way.effort.and(self.wanted.effort.clone().or(now.effort)),
        };
        // The daemon keeps the mode it hears of. The agent's own one would replace the mode it is about to ask for, which a restart
        // before that request then loses.
        let asks = self.mode_to_ask().is_some();
        self.news.mode = self.current_mode.clone().filter(|_| !asks);
        for (id, current, wanted) in [(&self.options.model, &self.options.current_model, &self.wanted.model), (&self.options.effort, &self.options.current_effort, &self.wanted.effort)] {
            if wanted.is_some() && current == wanted {
                self.options.taken.extend(id.clone());
            }
        }
        let mut out = if self.catching_up { Vec::new() } else { self.ask_for_wanted() };
        if !self.catching_up {
            out.extend(self.prompt_queued(&session));
        }
        (Signal::SessionId(session), out)
    }

    fn prompt_queued(&mut self, session: &str) -> Vec<Value> {
        let queued = std::mem::take(&mut self.queued);
        queued.iter().map(|(text, attachments)| self.prompt(session, text, attachments)).collect()
    }

    fn mode_to_ask(&self) -> Option<String> {
        let is_asked = self.options.mode.as_ref().is_some_and(|id| self.asked_options.contains(id));
        let changes = self.is_changing(&self.options.mode) || self.pending.values().any(|p| matches!(p, Pending::Mode(_)));
        self.picked.mode.clone().or_else(|| self.wanted.mode.clone().filter(|_| !is_asked)).filter(|m| self.modes.contains(m) && (changes || self.current_mode.as_ref() != Some(m)))
    }

    /// Whether the agent still owes the answer to an earlier daemon's request for `option`. It has another value once it takes that one.
    fn is_changing(&self, option: &Option<String>) -> bool {
        self.pending.values().any(|p| matches!(p, Pending::Option { id, .. } if option.as_ref() == Some(id)))
    }

    /// Asks the agent for each picked or `wanted` setting that it does not have now.
    fn ask_for_wanted(&mut self) -> Vec<Value> {
        let mode = self.mode_to_ask();
        let (wanted, picked) = (std::mem::take(&mut self.wanted), std::mem::take(&mut self.picked));
        let asked = std::mem::take(&mut self.asked_options);
        let is_new = |option: &Option<String>| option.as_ref().is_none_or(|id| !asked.contains(id));
        let model = picked.model.or(wanted.model.filter(|_| is_new(&self.options.model))).filter(|m| self.is_changing(&self.options.model) || self.options.current_model.as_ref() != Some(m));
        let effort = picked.effort.or(wanted.effort.filter(|_| is_new(&self.options.effort))).filter(|e| self.is_changing(&self.options.effort) || self.options.current_effort.as_ref() != Some(e));
        let mut out = mode.map(|mode| self.set_mode(&mode)).unwrap_or_default();
        out.extend(self.choose(model.as_deref(), effort.as_deref()));
        out
    }

    /// ACP's `modes` (`currentModeId`, `availableModes`), as `session/new` answers them.
    fn read_modes(&mut self, modes: &Value) {
        if let Some(available) = modes["availableModes"].as_array() {
            let modes: Vec<ModeInfo> = available
                .iter()
                .filter_map(|m| {
                    let value = m["id"].as_str()?.to_owned();
                    let label = m["name"].as_str().unwrap_or(&value).to_owned();
                    Some(ModeInfo { value, label, hint: m["description"].as_str().unwrap_or_default().to_owned(), cycles: true, risky: false })
                })
                .collect();
            if !modes.is_empty() {
                self.options.mode = None;
            }
            self.offers_modes(modes);
        }
        if let Some(current) = modes["currentModeId"].as_str() {
            self.mode_is(current);
        }
    }

    fn offers_modes(&mut self, modes: Vec<ModeInfo>) {
        self.modes = modes.iter().map(|m| m.value.clone()).collect();
        self.news.modes = Some(modes);
    }

    /// The modes of an agent that offers them only as a config option. `modes` count when an agent sends both: ACP tells it to keep the two in
    /// step, and prefers the option, but what ktrlr knows of the agents that send `modes` was seen with `session/set_mode`.
    fn read_mode_option(&mut self, option: &Value, entries: &[Value]) {
        if self.options.mode.is_none() && !self.modes.is_empty() {
            return;
        }
        let modes: Vec<ModeInfo> = entries
            .iter()
            .filter_map(|m| {
                let value = m["value"].as_str()?.to_owned();
                let label = m["name"].as_str().unwrap_or(&value).to_owned();
                Some(ModeInfo { value, label, hint: m["description"].as_str().unwrap_or_default().to_owned(), cycles: true, risky: false })
            })
            .collect();
        let Some(id) = option["id"].as_str().filter(|_| !modes.is_empty()) else { return self.lose_mode_option() };
        self.options.mode = Some(id.to_owned());
        self.offers_modes(modes);
        // Each change of any option repeats them all. A mode that did not move is no news: it would replace one the person just picked.
        if let Some(current) = option["currentValue"].as_str().filter(|now| self.current_mode.as_deref() != Some(*now)) {
            self.mode_is(current);
        }
    }

    /// Each list of options is the whole list, so an option that held the modes and is not in it is gone.
    fn lose_mode_option(&mut self) {
        if self.options.mode.take().is_some() {
            self.current_mode = None;
            self.offers_modes(Vec::new());
        }
    }

    fn mode_is(&mut self, mode: &str) {
        self.current_mode = Some(mode.to_owned());
        // `opened` tells the mode the session opens in. One heard before that could replace the mode it still has to ask for.
        if self.session.is_some() {
            self.news.mode = Some(mode.to_owned());
        }
    }

    /// The mode, model and effort among the agent's config options: each a select with its choices, flat or in groups.
    fn read_options(&mut self, options: &Value) {
        let Some(options) = options.as_array() else { return };
        let entries = |option: &Value| -> Vec<Value> {
            let flat = option["options"].as_array().into_iter().flatten();
            flat.flat_map(|o| match o["options"].as_array() {
                Some(group) => group.clone(),
                None => vec![o.clone()],
            })
            .collect()
        };
        let choices = |option: &Value| -> Vec<(String, String)> {
            entries(option).iter().filter_map(|o| Some((o["value"].as_str()?.to_owned(), o["name"].as_str().or(o["value"].as_str())?.to_owned()))).collect()
        };
        match options.iter().find(|o| o["category"] == "mode") {
            Some(mode) => self.read_mode_option(mode, &entries(mode)),
            None => self.lose_mode_option(),
        }
        let model = options.iter().find(|o| o["category"] == "model");
        let effort = options.iter().find(|o| o["category"] == "thought_level");
        let efforts: Vec<String> = effort.map(|e| choices(e).into_iter().map(|(value, _)| value).collect()).unwrap_or_default();
        if let Some(effort) = effort {
            self.options.effort = effort["id"].as_str().map(str::to_owned);
            self.options.current_effort = effort["currentValue"].as_str().map(str::to_owned);
            self.news.effort = self.options.current_effort.clone();
        }
        if let Some(model) = model {
            self.options.model = model["id"].as_str().map(str::to_owned);
            self.options.current_model = model["currentValue"].as_str().map(str::to_owned);
            self.news.model = self.options.current_model.clone();
            self.news.models = Some(choices(model).into_iter().map(|(value, label)| ModelChoice { value, label, resolved: None, efforts: efforts.clone(), runs: None }).collect());
        }
    }

    fn set_option(&mut self, option: Option<String>, value: &str) -> Option<Value> {
        let (session, id) = (self.session.clone()?, option?);
        let params = json!({ "sessionId": session, "configId": id, "value": value });
        Some(self.request("session/set_config_option", params, Pending::Option { id, value: value.to_owned() }))
    }

    fn reply(&mut self, items: &mut Transcript, id: &Value, record: &Value) -> (Vec<String>, Signal, Vec<Value>) {
        let Some(pending) = id.as_u64().and_then(|id| self.pending.remove(&id)) else { return (Vec::new(), Signal::None, Vec::new()) };
        let result = &record["result"];
        let error = record.get("error").map(|e| self.refusal(e));
        // A replayed request names only the option. By its answer the fold knows which one holds the modes.
        let pending = match pending {
            Pending::Option { id, value } if self.options.mode.as_ref() == Some(&id) => Pending::Mode(value),
            pending => pending,
        };
        match (pending, error) {
            (Pending::Initialize | Pending::New, Some(error)) => (Vec::new(), Signal::NotOpened { error }, Vec::new()),
            // Without its login the agent cannot say whether it still has the session, so a new one must not take its place.
            (Pending::Load, Some(error)) if record["error"]["code"] == AUTH_REQUIRED => (Vec::new(), Signal::NotOpened { error }, Vec::new()),
            (Pending::Initialize, None) => {
                self.login = result["authMethods"].as_array().into_iter().flatten().find_map(|m| m["description"].as_str()).map(str::to_owned);
                let can_load = result["agentCapabilities"]["loadSession"] == true;
                if let Some((cache, line)) = &self.known {
                    cache.put(self.agent, line, super::acp_list::Capabilities::from_initialize(result));
                }
                match self.resume.clone() {
                    Some(session) if can_load => {
                        // The replay is the whole conversation, so it replaces what an earlier process left.
                        self.before_load = Some(std::mem::take(items));
                        items.restart();
                        self.loading = true;
                        self.turn += 1;
                        let load = self.request("session/load", json!({ "sessionId": session, "cwd": self.cwd, "mcpServers": self.mcp_servers }), Pending::Load);
                        (Vec::new(), Signal::None, vec![load])
                    }
                    Some(_) => {
                        self.resume = None;
                        let note = self.note(items);
                        (vec![note], Signal::None, vec![self.new_session()])
                    }
                    None => (Vec::new(), Signal::None, vec![self.new_session()]),
                }
            }
            (Pending::New, None) => {
                let Some(session) = result["sessionId"].as_str().map(str::to_owned) else {
                    return (Vec::new(), Signal::NotOpened { error: "the agent answered session/new without a session id".into() }, Vec::new());
                };
                let (signal, sends) = self.opened(items, session, result);
                (Vec::new(), signal, sends)
            }
            (Pending::Load, None) => {
                let session = self.resume.take().unwrap_or_default();
                let changed = items.items.iter().map(|i| i.id.clone()).collect();
                let (signal, sends) = self.opened(items, session, result);
                (changed, signal, sends)
            }
            (Pending::Mode(mode), None) => {
                self.mode_is(&mode);
                self.read_answer(&result["configOptions"]);
                (Vec::new(), Signal::None, Vec::new())
            }
            (Pending::Mode(mode), Some(error)) => {
                self.never_had(&Values { mode: Some(mode), ..Values::default() });
                self.news.mode = self.current_mode.clone();
                self.news.refused = Some((Refused::Mode, error));
                (Vec::new(), Signal::None, Vec::new())
            }
            (Pending::Option { id, value }, None) => {
                let current = if self.options.effort.as_ref() == Some(&id) { &mut self.options.current_effort } else { &mut self.options.current_model };
                *current = Some(value);
                self.options.taken.push(id);
                self.read_answer(&result["configOptions"]);
                (Vec::new(), Signal::None, Vec::new())
            }
            (Pending::Option { id, value }, Some(error)) => {
                let asked = Some(value.clone());
                self.never_had(&if self.options.effort.as_ref() == Some(&id) { Values { effort: asked, ..Values::default() } } else { Values { model: asked, ..Values::default() } });
                let (refused, current) = if self.options.effort.as_ref() == Some(&id) { (Refused::Effort, &self.options.current_effort) } else { (Refused::Model, &self.options.current_model) };
                let works = current.clone().filter(|_| self.options.taken.contains(&id));
                self.news.refused = Some((refused, error));
                self.news.refused_pick = Some(RefusedPick { value, works });
                (Vec::new(), Signal::None, Vec::new())
            }
            // A session the agent no longer has: start a new one rather than leave the person with none.
            (Pending::Load, Some(_)) => {
                self.resume = None;
                self.loading = false;
                (Vec::new(), Signal::None, vec![self.new_session()])
            }
            (Pending::Prompt { values, .. }, error) => {
                self.open = None;
                self.asking.clear();
                let error = error.or_else(|| match result["stopReason"].as_str() {
                    Some("refusal") => Some(format!("{} refused to go on", self.agent)),
                    Some("max_tokens") => Some(format!("{} reached its token limit", self.agent)),
                    Some("max_turn_requests") => Some(format!("{} reached its limit of model requests for one turn", self.agent)),
                    _ => None,
                });
                // One that was cut off may have ended before the agent filed it, and a later one may have filed others.
                if error.is_none() && result["stopReason"] != "cancelled" && !self.pending.values().any(|p| matches!(p, Pending::Prompt { .. })) {
                    self.on_record = values;
                }
                (Vec::new(), Signal::TurnDone { error }, Vec::new())
            }
        }
    }

    /// The agent's error as the view shows it. A login is the terminal's to do: ktrlr sends no credentials, so the
    /// agent's own login flow runs where the person can answer it.
    fn refusal(&self, error: &Value) -> String {
        let message = error["message"].as_str().unwrap_or("the agent refused the request");
        if error["code"].as_i64() != Some(AUTH_REQUIRED) {
            return message.to_owned();
        }
        let how = self.login.as_deref().map(|how| format!(" ({})", how.trim_end_matches('.'))).unwrap_or_default();
        // gemini gives this code for every failure of its login, also one that no new login repairs.
        let said = if message.to_ascii_lowercase().starts_with(AUTH_REQUIRED_MESSAGE) { String::new() } else { format!(" It said: {message}") };
        format!("{} needs a login: switch to its terminal and log in there{how}, then send again.{said}", self.agent)
    }

    /// The one line a resumed conversation shows when the agent cannot replay it.
    fn note(&mut self, items: &mut Transcript) -> String {
        let id = "acp-no-history".to_owned();
        let text = format!("{} cannot reload earlier turns, so they show only in its terminal.", self.agent);
        items.entry(&id, || Item { text, ..adapter::item(id.clone(), ItemKind::Notice) });
        id
    }

    fn server_request(&mut self, items: &mut Transcript, method: &str, id: &Value, params: &Value) -> (Vec<String>, Signal, Vec<Value>) {
        match method {
            "session/request_permission" => {
                let call = &params["toolCall"];
                let Some(tool) = call["toolCallId"].as_str().map(str::to_owned) else {
                    return (Vec::new(), Signal::None, vec![json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": { "outcome": "cancelled" } } })]);
                };
                put_tool(items, call);
                let request = id.to_string();
                if let Some(call) = items.get_mut(&tool).and_then(|i| i.tool.as_mut()) {
                    call.status = ToolStatus::Asking;
                    call.request = Some(request.clone());
                    // What the answer needs later: `held_for` takes it from the input.
                    call.input["acpOptions"] = params["options"].clone();
                    call.host_only = call.name == MODE_SWITCH_KIND || once_option(&json!({ "options": params["options"] }), "allow_once").is_none() || !permission_shown(params);
                }
                self.open = None;
                self.asking.insert(tool.clone(), json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": { "outcome": "cancelled" } } }));
                (vec![tool.clone()], Signal::Asking { request, tool }, Vec::new())
            }
            "elicitation/create" => {
                let schema = &params["requestedSchema"];
                if params["mode"].as_str().is_some_and(|m| m != "form") || !schema["properties"].is_object() {
                    return (Vec::new(), Signal::None, vec![json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32602, "message": "ktrlr answers only form elicitation" } })]);
                }
                let mut tool = format!("elicit-{}", id.as_str().map_or_else(|| id.to_string(), str::to_owned));
                if items.get(&tool).is_some() {
                    tool = self.fresh_id(items);
                }
                let request = id.to_string();
                let input = json!({ "questions": elicitation_questions(params["message"].as_str().unwrap_or_default(), schema), "acpElicitation": schema });
                let item = items.entry(&tool, || adapter::item(tool.clone(), ItemKind::Tool));
                item.tool = Some(ToolCall { name: QUESTION_TOOL.into(), input, status: ToolStatus::Asking, request: Some(request.clone()), ..ToolCall::default() });
                self.open = None;
                self.asking.insert(tool.clone(), json!({ "jsonrpc": "2.0", "id": id, "result": { "action": "cancel" } }));
                (vec![tool.clone()], Signal::Asking { request, tool }, Vec::new())
            }
            _ => (Vec::new(), Signal::None, vec![json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("ktrlr does not answer {method}") } })]),
        }
    }

    fn update(&mut self, items: &mut Transcript, update: &Value) -> Vec<String> {
        match update["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => self.grow(items, ItemKind::Assistant, update),
            Some("agent_thought_chunk") => self.grow(items, ItemKind::Thinking, update),
            Some("user_message_chunk") => self.grow(items, ItemKind::User, update),
            Some("current_mode_update") => {
                if let Some(mode) = update["currentModeId"].as_str() {
                    let before = self.current();
                    // Once its session is open, a change is the agent's own and stays.
                    if self.session.is_some() && self.current_mode.as_deref() != Some(mode) {
                        self.wanted.mode = None;
                    }
                    self.mode_is(mode);
                    self.moved_from(&before);
                }
                Vec::new()
            }
            Some("config_option_update") => {
                let before = self.current();
                self.read_options(&update["configOptions"]);
                if self.session.is_some() {
                    self.wanted.model.take_if(|_| before.model != self.options.current_model);
                    self.wanted.effort.take_if(|_| before.effort != self.options.current_effort);
                    self.wanted.mode.take_if(|_| before.mode != self.current_mode);
                }
                self.moved_from(&before);
                Vec::new()
            }
            Some("available_commands_update") => {
                let commands = update["availableCommands"].as_array().into_iter().flatten().filter_map(|c| {
                    let name = c["name"].as_str()?.to_owned();
                    Some(CommandChoice {
                        description: c["description"].as_str().unwrap_or_default().to_owned(),
                        hint: c["input"]["hint"].as_str().map(str::to_owned),
                        kind: "command".into(),
                        insert: format!("/{name}"),
                        name,
                    })
                });
                self.news.commands = Some(commands.collect());
                Vec::new()
            }
            Some("plan") => {
                self.open = None;
                vec![self.plan(items, &update["entries"])]
            }
            Some("tool_call" | "tool_call_update") => {
                self.open = None;
                // The tool moved on, so its permission request has its answer.
                if update["status"].as_str().is_some_and(|s| s != "pending")
                    && let Some(tool) = update["toolCallId"].as_str()
                {
                    self.asking.remove(tool);
                }
                put_tool(items, update).into_iter().collect()
            }
            _ => Vec::new(),
        }
    }

    /// The turn's plan as one Todo item in claude's TodoWrite shape, which the app draws as a checklist. Each update
    /// sends the whole plan, so it replaces the item's list.
    fn plan(&mut self, items: &mut Transcript, entries: &Value) -> String {
        let id = match &self.plan {
            Some((turn, id)) if *turn == self.turn => id.clone(),
            _ => {
                let id = self.fresh_id(items);
                self.plan = Some((self.turn, id.clone()));
                id
            }
        };
        let todos: Vec<Value> = entries.as_array().into_iter().flatten().map(|e| json!({ "content": e["content"], "status": e["status"] })).collect();
        let item = items.entry(&id, || Item { tool: Some(ToolCall { name: PLAN_TOOL.into(), input: json!({}), ..ToolCall::default() }), ..adapter::item(id.clone(), ItemKind::Tool) });
        if let Some(tool) = item.tool.as_mut() {
            tool.input = json!({ "todos": todos });
            tool.status = if todos.iter().all(|t| t["status"] == "completed") { ToolStatus::Done } else { ToolStatus::Running };
        }
        id
    }

    /// The next item id no item of `items` has: a conversation keeps the items of the agent's earlier processes, whose
    /// numbers this fold starts over.
    fn fresh_id(&mut self, items: &Transcript) -> String {
        loop {
            self.pieces += 1;
            let id = format!("acp-{}-{}", self.turn, self.pieces);
            if items.get(&id).is_none() {
                return id;
            }
        }
    }

    /// A chunk joins the open item of its kind and message, or starts the next one. A chunk without a message id
    /// joins whatever its kind has open.
    fn grow(&mut self, items: &mut Transcript, kind: ItemKind, update: &Value) -> Vec<String> {
        let content = &update["content"];
        // Text for the model alone. OpenCode marks what it adds itself this way, such as the plan mode reminder in the person's message.
        if content["annotations"]["audience"].as_array().is_some_and(|audience| !audience.is_empty() && !audience.iter().any(|who| who == "user")) {
            return Vec::new();
        }
        let Some(text) = content["text"].as_str().filter(|_| content["type"] == "text") else { return Vec::new() };
        let message = update["messageId"].as_str();
        let id = match &self.open {
            Some(open) if open.kind == kind && !matches!((open.message.as_deref(), message), (Some(a), Some(b)) if a != b) => open.id.clone(),
            _ => {
                let id = self.fresh_id(items);
                self.open = Some(Open { kind, id: id.clone(), message: message.map(str::to_owned) });
                id
            }
        };
        // A replayed history is finished; a live chunk streams until the turn ends.
        let streaming = !self.loading;
        let item = items.entry(&id, || Item { streaming, ..adapter::item(id.clone(), kind) });
        item.text.push_str(text);
        vec![id]
    }
}

/// One choice of a form property: what the person sees, the value the agent gets, and a detail line.
struct Choice {
    label: String,
    value: Value,
    description: String,
}

fn choice_of_const(entry: &Value) -> Option<Choice> {
    let value = entry.get("const")?.clone();
    let label = entry["title"].as_str().map_or_else(|| value.as_str().map_or_else(|| value.to_string(), str::to_owned), str::to_owned);
    Some(Choice { label, value, description: entry["description"].as_str().unwrap_or_default().to_owned() })
}

/// The options a property offers, and whether several may be picked. A boolean offers Yes and No.
fn choices(schema: &Value) -> (Vec<Choice>, bool) {
    let of_enum = |values: &Value| -> Vec<Choice> {
        values.as_array().into_iter().flatten().map(|v| Choice { label: v.as_str().map_or_else(|| v.to_string(), str::to_owned), value: v.clone(), description: String::new() }).collect()
    };
    let of_const = |entries: &Value| -> Vec<Choice> { entries.as_array().into_iter().flatten().filter_map(choice_of_const).collect() };
    let single = |schema: &Value| {
        if schema["enum"].is_array() {
            of_enum(&schema["enum"])
        } else if schema["oneOf"].is_array() {
            of_const(&schema["oneOf"])
        } else {
            Vec::new()
        }
    };
    match schema["type"].as_str() {
        Some("boolean") => {
            (vec![Choice { label: "Yes".into(), value: json!(true), description: String::new() }, Choice { label: "No".into(), value: json!(false), description: String::new() }], false)
        }
        Some("array") => {
            let items = &schema["items"];
            let mut options = single(items);
            if options.is_empty() {
                options = of_const(&items["anyOf"]);
            }
            (options, true)
        }
        _ => (single(schema), false),
    }
}

/// The tool kind of an ACP ask that switches the agent's mode.
const MODE_SWITCH_KIND: &str = "switch_mode";

/// The id of the held ask's option of `kind` (`allow_once`, `reject_once`).
fn once_option<'a>(held: &'a Value, kind: &str) -> Option<&'a str> {
    held["options"].as_array()?.iter().find(|o| o["kind"] == kind)?["optionId"].as_str()
}

/// The form as questions in codex's shape. A form of one property takes the elicitation's message as its question;
/// a longer form puts the message before the first question.
fn elicitation_questions(message: &str, schema: &Value) -> Vec<Value> {
    let properties = schema["properties"].as_object().cloned().unwrap_or_default();
    let alone = properties.len() == 1;
    properties
        .iter()
        .enumerate()
        .map(|(index, (name, property))| {
            let title = property["title"].as_str().filter(|t| !t.is_empty());
            let own = property["description"].as_str().filter(|d| !d.is_empty()).or(title).unwrap_or(name);
            let question = match (alone && !message.is_empty(), index == 0 && !message.is_empty()) {
                (true, _) => message.to_owned(),
                (false, true) => format!("{message}\n\n{own}"),
                _ => own.to_owned(),
            };
            let (options, multi) = choices(property);
            let other = options.is_empty();
            let options: Vec<Value> = options.iter().map(|o| json!({ "label": o.label, "description": o.description })).collect();
            json!({ "id": name, "header": title.unwrap_or(name), "question": question, "options": options, "multiSelect": multi, "isOther": other })
        })
        .collect()
}

/// The form's content from the person's answers: each answered property as its schema's type. A number that does not
/// parse is left out for the agent to validate against its schema, as an unanswered property is.
fn elicitation_content(schema: &Value, answers: &BTreeMap<String, Vec<String>>) -> Value {
    let mut content = serde_json::Map::new();
    for (name, property) in schema["properties"].as_object().into_iter().flatten() {
        let Some(given) = answers.get(name).filter(|a| !a.is_empty()) else { continue };
        let (options, multi) = choices(property);
        let value_of = |label: &String| options.iter().find(|o| &o.label == label).map(|o| o.value.clone());
        let value = if multi {
            Some(Value::Array(given.iter().map(|l| value_of(l).unwrap_or_else(|| json!(l))).collect()))
        } else if let Some(value) = value_of(&given[0]) {
            Some(value)
        } else {
            match property["type"].as_str() {
                Some("boolean") => Some(json!(given[0] == "Yes")),
                Some("integer") => given[0].trim().parse::<i64>().ok().map(|n| json!(n)),
                Some("number") => given[0].trim().parse::<f64>().ok().map(|n| json!(n)),
                _ => Some(json!(given[0])),
            }
        };
        if let Some(value) = value {
            content.insert(name.clone(), value);
        }
    }
    Value::Object(content)
}

/// Whether the guest's row shows all that a permission request asks: `put_tool` keeps the title, the raw input, text content and one
/// diff. A field outside this list, a terminal or an image in the content, or a second diff (the row keeps one) makes it the host's.
fn permission_shown(params: &Value) -> bool {
    let only = |value: &Value, keys: &[&str]| value.as_object().is_some_and(|fields| fields.keys().all(|key| keys.contains(&key.as_str())));
    let call = &params["toolCall"];
    let parts = call["content"].as_array().map(Vec::as_slice).unwrap_or_default();
    let diffs = parts.iter().filter(|part| part["type"] == "diff").count();
    let readable = parts.iter().all(|part| match part["type"].as_str() {
        Some("content") => part["content"]["type"] == "text",
        Some("diff") => true,
        _ => false,
    });
    only(params, &["sessionId", "toolCall", "options", "_meta"])
        && only(call, &["toolCallId", "title", "kind", "status", "rawInput", "content", "locations", "rawOutput", "_meta"])
        && (call["content"].is_null() || call["content"].is_array())
        && readable
        && diffs <= 1
}

/// Builds or updates the tool item of an ACP `tool_call`, `tool_call_update` or a permission's `toolCall`. The tool's
/// name is ACP's kind, which `tool_kind` groups; its title is the input's `description`, as claude's Bash has it.
fn put_tool(items: &mut Transcript, call: &Value) -> Option<String> {
    let id = call["toolCallId"].as_str()?.to_owned();
    let item = items.entry(&id, || Item { tool: Some(ToolCall { name: "other".into(), input: json!({}), ..ToolCall::default() }), ..adapter::item(id.clone(), ItemKind::Tool) });
    let tool = item.tool.get_or_insert_with(ToolCall::default);
    if let Some(kind) = call["kind"].as_str() {
        tool.name = kind.to_owned();
    }
    if let Some(raw) = call["rawInput"].as_object() {
        let input = tool.input.as_object_mut().map(std::mem::take).unwrap_or_default();
        tool.input = Value::Object(input.into_iter().chain(raw.clone()).collect());
    }
    if let Some(title) = call["title"].as_str() {
        tool.input["description"] = json!(title);
    }
    if let Some(content) = call["content"].as_array() {
        let mut text = Vec::new();
        for part in content {
            match part["type"].as_str() {
                Some("content") => text.extend(part["content"]["text"].as_str().map(str::to_owned)),
                // The edit view reads claude's Edit input, so a diff fills it.
                Some("diff") => {
                    tool.input["file_path"] = part["path"].clone();
                    tool.input["old_string"] = json!(part["oldText"].as_str().unwrap_or_default());
                    tool.input["new_string"] = part["newText"].clone();
                }
                _ => {}
            }
        }
        if !text.is_empty() {
            tool.output = clip(&text.join("\n"), MAX_OUTPUT);
        }
    }
    match call["status"].as_str() {
        Some("pending" | "in_progress") if tool.status != ToolStatus::Asking => tool.status = ToolStatus::Running,
        Some("completed") => tool.status = ToolStatus::Done,
        Some("failed") if tool.status != ToolStatus::Denied => tool.status = ToolStatus::Failed,
        _ => {}
    }
    if matches!(tool.status, ToolStatus::Done | ToolStatus::Failed) {
        tool.request = None;
    }
    Some(id)
}

impl FoldApi for Fold {
    fn start(&mut self) -> Vec<Value> {
        vec![self.request("initialize", initialize_params(), Pending::Initialize)]
    }

    fn apply(&mut self, items: &mut Transcript, record: &Value) -> (Vec<String>, Signal, Vec<Value>) {
        self.news.history |= self.loading;
        match (record.get("method").and_then(Value::as_str), record.get("id")) {
            (Some(method), Some(id)) => self.server_request(items, method, id, &record["params"]),
            (Some("session/update"), None) => (self.update(items, &record["params"]["update"]), Signal::None, Vec::new()),
            (Some(_), None) => (Vec::new(), Signal::None, Vec::new()),
            (None, Some(id)) => self.reply(items, id, record),
            (None, None) => (Vec::new(), Signal::None, Vec::new()),
        }
    }

    fn loads_history(&self) -> bool {
        self.loading || self.before_load.is_some() || (self.resume.is_some() && self.session.is_none())
    }

    fn take_unloaded(&mut self) -> Option<Transcript> {
        self.before_load.take()
    }

    fn held_messages(&self) -> usize {
        self.queued.len()
    }

    fn drop_held(&mut self) -> bool {
        !std::mem::take(&mut self.queued).is_empty()
    }

    fn keep_first_held(&mut self) {
        self.queued.truncate(1);
    }

    /// `session/prompt` has no steer: a message sent mid-turn waits in the daemon's queue (`queue::hold_until_turn_ends`).
    fn steer(&self) -> Steer {
        Steer::AfterTurn
    }

    fn send(&mut self, text: &str, attachments: &Attachments) -> Vec<Value> {
        match self.session.clone().filter(|_| !self.loading && !self.catching_up) {
            Some(session) => vec![self.prompt(&session, text, attachments)],
            None => {
                self.queued.push((text.to_owned(), attachments.clone()));
                Vec::new()
            }
        }
    }

    /// `session/cancel`, then `cancelled` for each permission request and `cancel` for each elicitation still open, as
    /// the spec asks of the client. The agent answers the prompt with `cancelled`.
    fn interrupt(&mut self) -> Vec<Value> {
        let Some(session) = self.session.clone() else { return Vec::new() };
        let cancel = json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": session } });
        std::iter::once(cancel).chain(self.asking.drain().map(|(_, reply)| reply)).collect()
    }

    fn answer(&self, _request: &str, held: &Value, allow: bool, _message: Option<&str>, answers: Option<&BTreeMap<String, Vec<String>>>, _mode: Option<&str>) -> Value {
        if let Some(schema) = held.get("elicitation") {
            let content = answers.map(|a| elicitation_content(schema, a));
            let result = match content {
                Some(content) if allow || answers.is_some_and(|a| !a.is_empty()) => json!({ "action": "accept", "content": content }),
                _ => json!({ "action": "decline" }),
            };
            return json!({ "jsonrpc": "2.0", "id": held["id"], "result": result });
        }
        let options = held["options"].as_array().cloned().unwrap_or_default();
        let pick = |kinds: &[&str]| kinds.iter().find_map(|kind| options.iter().find(|o| o["kind"] == *kind)).and_then(|o| o["optionId"].as_str());
        let chosen = if allow { pick(&["allow_once", "allow_always"]) } else { pick(&["reject_once", "reject_always"]) };
        let outcome = match chosen {
            Some(option) => json!({ "outcome": "selected", "optionId": option }),
            None => json!({ "outcome": "cancelled" }),
        };
        json!({ "jsonrpc": "2.0", "id": held["id"], "result": { "outcome": outcome } })
    }

    /// A guest picks only the agent's once options: its allow and its reject never stand for later calls. A mode switch is the host's.
    fn guest_answer(&self, _request: &str, held: &Value, tool: &ToolCall, answer: &adapter::GuestAnswer) -> Result<Value, &'static str> {
        if let Some(schema) = held.get("elicitation") {
            let result = match answer.answers.as_ref().filter(|_| answer.allow) {
                Some(answers) => json!({ "action": "accept", "content": elicitation_content(schema, answers) }),
                None => json!({ "action": "decline" }),
            };
            return Ok(json!({ "jsonrpc": "2.0", "id": held["id"], "result": result }));
        }
        if answer.answers.is_some() {
            return Err("This approval takes no answers");
        }
        if answer.allow && tool.name == MODE_SWITCH_KIND {
            return Err("Only the host can switch the agent's mode");
        }
        let kind = if answer.allow { "allow_once" } else { "reject_once" };
        let option = once_option(held, kind).ok_or(if answer.allow {
            "The agent offers no allow for this call alone, so only the host can answer"
        } else {
            "The agent offers no decline for this call alone, so only the host can answer"
        })?;
        Ok(json!({ "jsonrpc": "2.0", "id": held["id"], "result": { "outcome": { "outcome": "selected", "optionId": option } } }))
    }

    fn take_news(&mut self) -> ModelNews {
        std::mem::take(&mut self.news)
    }

    fn take_on_record(&mut self) -> Option<OnRecord> {
        let conversation = self.session.clone().filter(|_| named(self.agent).is_some_and(|program| program.reopens_as_left))?;
        let now = Some(OnRecord { conversation, values: self.on_record.clone(), gave_way: Values::default() });
        if now == self.told_on_record {
            return None;
        }
        self.told_on_record.clone_from(&now);
        now
    }

    /// The model and effort as the agent's config options. One it does not offer is left alone. Before the session is open they wait for it.
    fn choose(&mut self, model: Option<&str>, effort: Option<&str>) -> Vec<Value> {
        let waits = self.session.is_none();
        for (wanted, picked, new) in [(&mut self.wanted.model, &mut self.picked.model, model), (&mut self.wanted.effort, &mut self.picked.effort, effort)] {
            if let Some(new) = new {
                *wanted = None;
                *picked = waits.then(|| new.to_owned());
            }
        }
        let model = model.and_then(|m| self.set_option(self.options.model.clone(), m));
        let effort = effort.and_then(|e| self.set_option(self.options.effort.clone(), e));
        model.into_iter().chain(effort).collect()
    }

    fn set_mode(&mut self, mode: &str) -> Vec<Value> {
        self.wanted.mode = None;
        self.picked.mode = self.session.is_none().then(|| mode.to_owned());
        if self.options.mode.is_some() {
            return self.set_option(self.options.mode.clone(), mode).into_iter().collect();
        }
        let Some(session) = self.session.clone() else { return Vec::new() };
        vec![self.request("session/set_mode", json!({ "sessionId": session, "modeId": mode }), Pending::Mode(mode.to_owned()))]
    }

    fn held_for(&self, request: &str, tool_input: Value) -> Value {
        if let Some(schema) = tool_input.get("acpElicitation") {
            return json!({ "id": serde_json::from_str::<Value>(request).unwrap_or(Value::Null), "elicitation": schema });
        }
        json!({ "id": serde_json::from_str::<Value>(request).unwrap_or(Value::Null), "options": tool_input["acpOptions"] })
    }

    fn refused(&self, record: &Value) -> bool {
        matches!(record["result"]["action"].as_str(), Some("decline" | "cancel"))
    }

    fn opened_new(&mut self) {
        self.resume = None;
    }

    /// The settings that no earlier daemon asked for: it was gone before the answer that opened the session. Then the messages sent during
    /// the replay, which must not run without those settings.
    fn caught_up(&mut self) -> Vec<Value> {
        self.catching_up = false;
        let Some(session) = self.session.clone() else { return Vec::new() };
        let mut out = self.ask_for_wanted();
        out.extend(self.prompt_queued(&session));
        out
    }

    /// The earlier daemon's request is pending again, as it was there. A setting that daemon asked for is not `wanted` any more, and neither
    /// is any once it sent something else to the open session: it had its chance to ask. It can have stopped between two settings. `session/new` or `session/load` replays before
    /// the `initialize` answer that made it, so that answer takes the same path again. A record with an id and no
    /// method is that daemon's answer to the agent's request of that id.
    fn replay_sent(&mut self, record: &Value) -> Option<String> {
        let Some(method) = record["method"].as_str() else { return record.get("id").map(Value::to_string) };
        let params = &record["params"];
        if self.session.is_some() && !matches!(method, "session/set_mode" | "session/set_config_option") {
            self.wanted = Wanted::default();
        }
        let pending = match method {
            "initialize" => Pending::Initialize,
            "session/new" => {
                self.resume = None;
                Pending::New
            }
            "session/load" => {
                self.resume = params["sessionId"].as_str().map(str::to_owned);
                Pending::Load
            }
            // The notes have what a daemon sent at the answer before that answer, so the session does not read as open yet.
            "session/prompt" => {
                self.wanted = Wanted::default();
                self.turn += 1;
                self.open = None;
                self.prompts(params["prompt"][0]["text"].as_str().unwrap_or_default(), record["id"].as_u64().unwrap_or(self.next))
            }
            "session/set_mode" => {
                self.wanted.mode = None;
                Pending::Mode(params["modeId"].as_str().unwrap_or_default().to_owned())
            }
            "session/set_config_option" => {
                let text = |name: &str| params[name].as_str().unwrap_or_default().to_owned();
                self.asked_options.push(text("configId"));
                Pending::Option { id: text("configId"), value: text("value") }
            }
            "session/cancel" => {
                self.asking.clear();
                return None;
            }
            _ => return None,
        };
        let id = record["id"].as_u64()?;
        self.pending.insert(id, pending);
        self.next = self.next.max(id + 1);
        None
    }

    /// Ready once the session exists, not on the first record: `initialize` comes first.
    fn ready_on_record(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(fold: &mut Fold, items: &mut Transcript, record: Value) -> (Vec<String>, Signal, Vec<Value>) {
        fold.apply(items, &record)
    }

    fn update(update: Value) -> Value {
        json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": "s-1", "update": update } })
    }

    fn opened() -> (Fold, Transcript) {
        let mut fold = Fold::new("gemini", None, "/w");
        let mut items = Transcript::default();
        let start = fold.start();
        assert_eq!((start[0]["method"].as_str(), start[0]["params"]["protocolVersion"].as_u64()), (Some("initialize"), Some(1)));
        assert_eq!(start[0]["params"]["clientCapabilities"]["terminal"], false, "ktrlr owns no terminals for the agent yet");
        assert_eq!(start[0]["params"]["clientCapabilities"]["elicitation"], json!({ "form": {} }), "form elicitation only, no url mode");
        let (_, _, out) = run(&mut fold, &mut items, json!({ "id": 1, "result": { "protocolVersion": 1, "agentCapabilities": {} } }));
        assert_eq!((out[0]["method"].as_str(), out[0]["params"]["cwd"].as_str()), (Some("session/new"), Some("/w")));
        let (_, signal, _) = run(&mut fold, &mut items, json!({ "id": 2, "result": { "sessionId": "s-1" } }));
        assert_eq!(signal, Signal::SessionId("s-1".into()));
        (fold, items)
    }

    #[test]
    fn acp_cannot_steer_a_turn_so_the_daemon_holds_the_message_until_it_ends() {
        let (fold, _) = opened();
        assert_eq!(fold.steer(), Steer::AfterTurn);
    }

    #[test]
    fn a_message_sent_before_the_session_exists_goes_out_once_it_does() {
        let mut fold = Fold::new("gemini", None, "/w");
        let mut items = Transcript::default();
        fold.start();
        assert!(fold.send("hi", &Attachments::default()).is_empty());
        run(&mut fold, &mut items, json!({ "id": 1, "result": { "agentCapabilities": {} } }));
        let (_, _, out) = run(&mut fold, &mut items, json!({ "id": 2, "result": { "sessionId": "s-1" } }));
        assert_eq!(out.len(), 1);
        assert_eq!((out[0]["method"].as_str(), out[0]["params"]["sessionId"].as_str(), out[0]["params"]["prompt"][0]["text"].as_str()), (Some("session/prompt"), Some("s-1"), Some("hi")));
    }

    #[test]
    fn chunks_of_one_kind_grow_one_item_until_another_kind_or_a_tool_comes_between() {
        let (mut fold, mut items) = opened();
        fold.send("go", &Attachments { files: vec!["/w/notes.md".into()], ..Attachments::default() });
        for record in [
            update(json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "Thinking" } })),
            update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Hel" } })),
            update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "lo" } })),
            update(json!({ "sessionUpdate": "tool_call", "toolCallId": "c1", "title": "Run ls", "kind": "execute", "status": "pending", "rawInput": { "command": "ls" } })),
            update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed", "content": [{ "type": "content", "content": { "type": "text", "text": "a.txt" } }] })),
            update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Done" } })),
            update(json!({ "sessionUpdate": "some_future_kind", "anything": 1 })),
        ] {
            run(&mut fold, &mut items, record);
        }
        let shown: Vec<(ItemKind, &str)> = items.items.iter().map(|i| (i.kind, i.text.as_str())).collect();
        assert_eq!(shown, [(ItemKind::Thinking, "Thinking"), (ItemKind::Assistant, "Hello"), (ItemKind::Tool, ""), (ItemKind::Assistant, "Done")]);
        let tool = items.items[2].tool.as_ref().unwrap();
        assert_eq!(
            (tool.name.as_str(), tool.input["command"].as_str(), tool.input["description"].as_str(), tool.output.as_str(), tool.status),
            ("execute", Some("ls"), Some("Run ls"), "a.txt", ToolStatus::Done)
        );
        let (_, signal, _) = run(&mut fold, &mut items, json!({ "id": 3, "result": { "stopReason": "end_turn" } }));
        assert_eq!(signal, Signal::TurnDone { error: None });
    }

    #[test]
    fn a_new_message_id_starts_a_new_item_and_chunks_without_one_join_their_kind() {
        let (mut fold, mut items) = opened();
        fold.send("go", &Attachments::default());
        let chunk = |message: Option<&str>, text: &str| {
            let mut update = json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } });
            if let Some(message) = message {
                update["messageId"] = json!(message);
            }
            update
        };
        for record in [chunk(Some("m1"), "One"), chunk(Some("m1"), "."), chunk(Some("m2"), "Two"), chunk(None, "!")] {
            run(&mut fold, &mut items, self::update(record));
        }
        let shown: Vec<&str> = items.items.iter().map(|i| i.text.as_str()).collect();
        assert_eq!(shown, ["One.", "Two!"]);
    }

    #[test]
    fn a_chunk_that_is_not_for_the_person_stays_out_of_their_message() {
        let (mut fold, mut items) = opened();
        let part =
            |text: &str, annotations: Value| update(json!({ "sessionUpdate": "user_message_chunk", "messageId": "m1", "content": { "type": "text", "text": text, "annotations": annotations } }));
        for record in [
            part("fix it", Value::Null),
            part("Plan mode is active", json!({ "audience": ["assistant"] })),
            part(" now", json!({ "audience": ["user", "assistant"] })),
            part("!", json!({ "priority": 1 })),
            part("!", json!({ "audience": [] })),
        ] {
            run(&mut fold, &mut items, record);
        }
        assert_eq!(items.items.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(), ["fix it now!!"]);
    }

    #[test]
    fn an_auth_error_says_to_log_in_in_the_terminal_with_the_agents_own_hint() {
        let mut fold = Fold::new("opencode", None, "/w");
        let mut items = Transcript::default();
        fold.start();
        let methods = json!([{ "id": "opencode-login", "name": "Login", "description": "Run `opencode auth login` in the terminal" }]);
        run(&mut fold, &mut items, json!({ "id": 1, "result": { "agentCapabilities": {}, "authMethods": methods } }));
        let (_, signal, _) = run(&mut fold, &mut items, json!({ "id": 2, "error": { "code": -32000, "message": "Authentication required" } }));
        assert_eq!(signal, Signal::NotOpened { error: "opencode needs a login: switch to its terminal and log in there (Run `opencode auth login` in the terminal), then send again.".into() });

        let (mut fold, mut items) = opened();
        fold.send("go", &Attachments::default());
        let (_, signal, _) = run(&mut fold, &mut items, json!({ "id": 3, "error": { "code": -32000, "message": "Authentication required" } }));
        assert_eq!(signal, Signal::TurnDone { error: Some("gemini needs a login: switch to its terminal and log in there, then send again.".into()) });
    }

    #[test]
    fn a_permission_request_asks_and_the_answer_picks_the_agents_own_option() {
        let (mut fold, mut items) = opened();
        let options = json!([
            { "optionId": "yes-always", "name": "Always allow", "kind": "allow_always" },
            { "optionId": "yes", "name": "Allow", "kind": "allow_once" },
            { "optionId": "no", "name": "Reject", "kind": "reject_once" },
        ]);
        let request = json!({ "jsonrpc": "2.0", "id": 7, "method": "session/request_permission", "params": { "sessionId": "s-1", "toolCall": { "toolCallId": "c1", "title": "Edit a.rs", "kind": "edit" }, "options": options } });
        let (changed, signal, out) = run(&mut fold, &mut items, request);
        assert_eq!((changed, signal, out.len()), (vec!["c1".to_owned()], Signal::Asking { request: "7".into(), tool: "c1".into() }, 0));
        let held = fold.held_for("7", items.get("c1").unwrap().tool.as_ref().unwrap().input.clone());
        assert_eq!(fold.answer("7", &held, true, None, None, None), json!({ "jsonrpc": "2.0", "id": 7, "result": { "outcome": { "outcome": "selected", "optionId": "yes" } } }));
        assert_eq!(fold.answer("7", &held, false, None, None, None)["result"]["outcome"]["optionId"], "no");
        let none = fold.held_for("8", json!({}));
        assert_eq!(fold.answer("8", &none, true, None, None, None)["result"]["outcome"], json!({ "outcome": "cancelled" }));
    }

    fn elicit(fold: &mut Fold, items: &mut Transcript, id: u64, params: Value) -> (Vec<String>, Signal, Vec<Value>) {
        run(fold, items, json!({ "jsonrpc": "2.0", "id": id, "method": "elicitation/create", "params": params }))
    }

    fn held(fold: &Fold, items: &Transcript, tool: &str, request: &str) -> Value {
        fold.held_for(request, items.get(tool).unwrap().tool.as_ref().unwrap().input.clone())
    }

    fn picks(pairs: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), v.iter().map(|s| (*s).to_owned()).collect())).collect()
    }

    #[test]
    fn a_single_enum_elicitation_asks_with_its_message_and_the_pick_goes_back_as_content() {
        let (mut fold, mut items) = opened();
        let params = json!({ "sessionId": "s-1", "mode": "form", "message": "Which branch?", "requestedSchema": { "type": "object", "properties": { "branch": { "type": "string", "title": "Branch", "enum": ["A", "B"] } }, "required": ["branch"] } });
        let (changed, signal, out) = elicit(&mut fold, &mut items, 11, params);
        assert_eq!((changed, signal, out.len()), (vec!["elicit-11".to_owned()], Signal::Asking { request: "11".into(), tool: "elicit-11".into() }, 0));
        let call = items.get("elicit-11").unwrap().tool.as_ref().unwrap();
        assert_eq!((call.name.as_str(), call.status, call.request.as_deref()), ("ask_person", ToolStatus::Asking, Some("11")));
        let question = &call.input["questions"][0];
        assert_eq!(
            (question["id"].as_str(), question["header"].as_str(), question["question"].as_str(), question["isOther"].as_bool()),
            (Some("branch"), Some("Branch"), Some("Which branch?"), Some(false))
        );
        assert_eq!(question["options"], json!([{ "label": "A", "description": "" }, { "label": "B", "description": "" }]));
        let held = held(&fold, &items, "elicit-11", "11");
        assert_eq!(
            fold.answer("11", &held, true, None, Some(&picks(&[("branch", &["B"])])), None),
            json!({ "jsonrpc": "2.0", "id": 11, "result": { "action": "accept", "content": { "branch": "B" } } })
        );
    }

    #[test]
    fn a_multi_property_form_converts_each_answer_to_its_schema_type() {
        let (mut fold, mut items) = opened();
        let schema = json!({ "type": "object", "properties": {
            "confirm": { "type": "boolean", "title": "Sure?" },
            "mode": { "type": "string", "title": "Mode", "oneOf": [{ "const": "fast", "title": "Fast", "description": "skips checks" }, { "const": "safe", "title": "Safe" }] },
            "tags": { "type": "array", "items": { "anyOf": [{ "const": "t1", "title": "One" }, { "const": "t2", "title": "Two" }] } },
            "count": { "type": "integer", "description": "How many?" },
            "ratio": { "type": "number" },
            "note": { "type": "string" },
            "skipped": { "type": "string" },
        } });
        elicit(&mut fold, &mut items, 12, json!({ "mode": "form", "message": "Set up", "requestedSchema": schema }));
        let call = items.get("elicit-12").unwrap().tool.as_ref().unwrap();
        let questions = call.input["questions"].as_array().unwrap();
        let by = |id: &str| questions.iter().find(|q| q["id"] == id).unwrap();
        assert!(questions.iter().any(|q| q["question"].as_str().is_some_and(|t| t.starts_with("Set up\n\n"))), "the message leads one question");
        assert_eq!(by("confirm")["options"][0]["label"], "Yes");
        assert_eq!(by("mode")["options"][0], json!({ "label": "Fast", "description": "skips checks" }));
        assert_eq!((by("tags")["multiSelect"].clone(), by("tags")["options"][1]["label"].clone()), (json!(true), json!("Two")));
        assert_eq!((by("count")["isOther"].clone(), by("count")["options"].clone()), (json!(true), json!([])));
        assert!(by("count")["question"].as_str().unwrap().contains("How many?"));
        let held = held(&fold, &items, "elicit-12", "12");
        let answers = picks(&[("confirm", &["Yes"]), ("mode", &["Safe"]), ("tags", &["One", "Two"]), ("count", &["3"]), ("ratio", &["nope"]), ("note", &["hi"])]);
        let reply = fold.answer("12", &held, true, None, Some(&answers), None);
        assert_eq!(reply["result"], json!({ "action": "accept", "content": { "confirm": true, "mode": "safe", "tags": ["t1", "t2"], "count": 3, "note": "hi" } }));
        let no = picks(&[("confirm", &["No"])]);
        assert_eq!(fold.answer("12", &held, true, None, Some(&no), None)["result"]["content"], json!({ "confirm": false }));
    }

    #[test]
    fn declining_an_elicitation_sends_decline_and_an_interrupt_cancels_it() {
        let (mut fold, mut items) = opened();
        let schema = json!({ "type": "object", "properties": { "x": { "type": "string" } } });
        elicit(&mut fold, &mut items, 13, json!({ "mode": "form", "message": "m", "requestedSchema": schema }));
        let held = held(&fold, &items, "elicit-13", "13");
        assert_eq!(fold.answer("13", &held, false, None, None, None), json!({ "jsonrpc": "2.0", "id": 13, "result": { "action": "decline" } }));
        run(&mut fold, &mut items, json!({ "id": 2, "result": { "sessionId": "s-1" } }));
        run(&mut fold, &mut items, json!({ "jsonrpc": "2.0", "id": 14, "method": "session/request_permission", "params": { "toolCall": { "toolCallId": "c1" }, "options": [] } }));
        let out = fold.interrupt();
        assert!(out.contains(&json!({ "jsonrpc": "2.0", "id": 13, "result": { "action": "cancel" } })), "{out:?}");
        assert!(out.contains(&json!({ "jsonrpc": "2.0", "id": 14, "result": { "outcome": { "outcome": "cancelled" } } })), "{out:?}");
    }

    #[test]
    fn url_elicitation_and_a_form_without_properties_are_refused() {
        let (mut fold, mut items) = opened();
        let (changed, signal, out) = elicit(&mut fold, &mut items, 15, json!({ "mode": "url", "message": "Log in", "url": "https://example.com" }));
        assert_eq!((changed.len(), signal), (0, Signal::None));
        assert_eq!((out[0]["id"].clone(), out[0]["error"]["code"].clone()), (json!(15), json!(-32602)));
        let (_, _, out) = elicit(&mut fold, &mut items, 16, json!({ "mode": "form", "message": "m", "requestedSchema": {} }));
        assert_eq!(out[0]["error"]["code"], -32602);
    }

    #[test]
    fn a_held_session_loads_when_the_agent_can_and_otherwise_starts_anew_with_a_note() {
        let mut fold = Fold::new("gemini", Some("s-old".into()), "/w");
        let mut items = Transcript::default();
        fold.start();
        let (_, _, out) = run(&mut fold, &mut items, json!({ "id": 1, "result": { "agentCapabilities": { "loadSession": true } } }));
        assert_eq!((out[0]["method"].as_str(), out[0]["params"]["sessionId"].as_str()), (Some("session/load"), Some("s-old")));
        run(&mut fold, &mut items, update(json!({ "sessionUpdate": "user_message_chunk", "content": { "type": "text", "text": "earlier" } })));
        let (_, signal, _) = run(&mut fold, &mut items, json!({ "id": 2, "result": null }));
        assert_eq!(signal, Signal::SessionId("s-old".into()));
        assert_eq!((items.items[0].kind, items.items[0].streaming), (ItemKind::User, false), "a replay is finished history");

        let mut fold = Fold::new("copilot", Some("s-old".into()), "/w");
        let mut items = Transcript::default();
        fold.start();
        let (changed, _, out) = run(&mut fold, &mut items, json!({ "id": 1, "result": { "agentCapabilities": {} } }));
        assert_eq!(out[0]["method"], "session/new");
        assert_eq!(items.get(&changed[0]).unwrap().text, "copilot cannot reload earlier turns, so they show only in its terminal.");
    }

    #[test]
    fn the_cancel_is_a_notification_and_a_failed_prompt_ends_the_turn_with_its_error() {
        let (mut fold, mut items) = opened();
        fold.send("go", &Attachments::default());
        run(&mut fold, &mut items, json!({ "id": 9, "method": "session/request_permission", "params": { "toolCall": { "toolCallId": "c1" }, "options": [] } }));
        let cancel = fold.interrupt();
        assert_eq!((cancel[0]["method"].as_str(), cancel[0].get("id")), (Some("session/cancel"), None));
        assert_eq!(cancel[1], json!({ "jsonrpc": "2.0", "id": 9, "result": { "outcome": { "outcome": "cancelled" } } }), "the open request is answered");
        assert_eq!(fold.interrupt().len(), 1, "once");
        let (_, signal, _) = run(&mut fold, &mut items, json!({ "id": 3, "error": { "code": -32603, "message": "quota exceeded" } }));
        assert_eq!(signal, Signal::TurnDone { error: Some("quota exceeded".into()) });
    }

    #[test]
    fn the_plan_is_one_checklist_per_turn_that_each_update_replaces() {
        let (mut fold, mut items) = opened();
        fold.send("go", &Attachments::default());
        let entries = |second: &str| {
            update(json!({ "sessionUpdate": "plan", "entries": [{ "content": "Read", "priority": "high", "status": "completed" }, { "content": "Fix", "priority": "high", "status": second }] }))
        };
        run(&mut fold, &mut items, entries("in_progress"));
        let (changed, _, _) = run(&mut fold, &mut items, entries("completed"));
        assert_eq!(items.items.len(), 1);
        let tool = items.get(&changed[0]).unwrap().tool.as_ref().unwrap();
        assert_eq!((named("gemini").unwrap().tool_kind(&tool.name), tool.status), (Some(ToolKind::Todo), ToolStatus::Done));
        assert_eq!(tool.input["todos"][1], json!({ "content": "Fix", "status": "completed" }));
        let steps = named("gemini").unwrap().todos(&tool.name, &tool.input);
        assert_eq!(steps.iter().map(|step| step.text.as_str()).collect::<Vec<_>>(), ["Read", "Fix"], "the todo card reads the plan from `todos`");
    }

    #[test]
    fn the_sessions_mode_model_and_effort_go_to_the_agent_once_its_session_opens() {
        let mut fold = Fold::new("gemini", None, "/w");
        fold.wanted = Wanted { mode: Some("yolo".into()), model: Some("smart".into()), effort: Some("high".into()) };
        let mut items = Transcript::default();
        fold.start();
        run(&mut fold, &mut items, json!({ "id": 1, "result": { "agentCapabilities": {} } }));
        let options = json!([
            { "id": "m", "category": "model", "currentValue": "fast", "options": [{ "group": "g", "name": "G", "options": [{ "value": "fast", "name": "Fast" }, { "value": "smart", "name": "Smart" }] }] },
            { "id": "t", "category": "thought_level", "currentValue": "low", "options": [{ "value": "low", "name": "Low" }, { "value": "high", "name": "High" }] },
        ]);
        let modes = json!({ "currentModeId": "default", "availableModes": [{ "id": "default", "name": "Default" }, { "id": "yolo", "name": "YOLO" }] });
        let (_, _, out) = run(&mut fold, &mut items, json!({ "id": 2, "result": { "sessionId": "s-1", "modes": modes, "configOptions": options } }));
        let sent: Vec<(String, Value)> = out.iter().map(|r| (r["method"].as_str().unwrap().to_owned(), r["params"].clone())).collect();
        assert_eq!(sent[0], ("session/set_mode".to_owned(), json!({ "sessionId": "s-1", "modeId": "yolo" })));
        assert_eq!(sent[1].1, json!({ "sessionId": "s-1", "configId": "m", "value": "smart" }));
        assert_eq!(sent[2].1, json!({ "sessionId": "s-1", "configId": "t", "value": "high" }));
        let news = fold.take_news();
        let models = news.models.unwrap();
        assert_eq!((models.len(), models[1].efforts.clone(), news.effort.as_deref()), (2, vec!["low".to_owned(), "high".to_owned()], Some("low")), "grouped choices are flattened");
        let (_, _, _) = run(&mut fold, &mut items, json!({ "id": 3, "error": { "message": "no such mode" } }));
        assert_eq!(fold.take_news().refused, Some((Refused::Mode, "no such mode".into())));
    }

    #[test]
    fn a_replay_asks_only_for_the_settings_no_earlier_daemon_asked_for_and_nobody_changed() {
        let option = |id: &str, category: &str, now: &str| json!({ "id": id, "category": category, "currentValue": now, "options": [{ "value": now }] });
        let opened = json!({ "id": 2, "result": {
            "modes": { "currentModeId": "default", "availableModes": [{ "id": "default" }, { "id": "yolo" }] },
            "configOptions": [option("m", "model", "fast"), option("t", "thought_level", "low")],
        } });
        let sent = |method: &str| json!({ "id": 3, "method": method, "params": { "modeId": "yolo", "configId": "m" } });
        let same = update(json!({ "sessionUpdate": "config_option_update", "configOptions": [option("m", "model", "fast"), option("t", "thought_level", "low")] }));
        let moved = update(json!({ "sessionUpdate": "config_option_update", "configOptions": [option("m", "model", "own"), option("t", "thought_level", "low")] }));
        let mode_moved = update(json!({ "sessionUpdate": "current_mode_update", "currentModeId": "plan" }));
        let (all, options): (&[&str], &[&str]) = (&["yolo", "smart", "high"], &["smart", "high"]);
        for (name, before, after, later, asks) in [
            ("nothing else", None, None, None, all),
            ("told the same again", None, Some(same), None, all),
            ("the agent moved its model", None, Some(moved.clone()), None, &["yolo", "high"]),
            ("the agent moved its mode", None, Some(mode_moved.clone()), None, options),
            ("a daemon asked for the mode at the answer", Some(sent("session/set_mode")), None, None, options),
            ("a daemon asked for the model at the answer", Some(sent("session/set_config_option")), None, None, &["yolo", "high"]),
            ("a daemon sent a waiting message at the answer", Some(sent("session/prompt")), None, None, &[]),
            ("a daemon asked for the mode later", None, None, Some(sent("session/set_mode")), options),
            ("a daemon asked for the model later", None, None, Some(sent("session/set_config_option")), &["yolo", "high"]),
            ("a daemon sent a message later", None, None, Some(sent("session/prompt")), &[]),
        ] {
            let mut fold = Fold::new("gemini", Some("s-1".into()), "/w");
            fold.catching_up = true;
            fold.wanted = Wanted { mode: Some("yolo".into()), model: Some("smart".into()), effort: Some("high".into()) };
            let mut items = Transcript::default();
            fold.replay_sent(&json!({ "id": 2, "method": "session/load", "params": { "sessionId": "s-1" } }));
            before.iter().for_each(|record| drop(fold.replay_sent(record)));
            // What the agent says while it still loads is part of the opening.
            for record in [&mode_moved, &moved] {
                run(&mut fold, &mut items, record.clone());
            }
            assert_eq!(fold.take_news().mode, None, "{name}: a restart now would lose the mode to ask for");
            let (_, _, out) = run(&mut fold, &mut items, opened.clone());
            assert!(out.is_empty(), "{name}: {out:?}");
            fold.take_news();
            after.into_iter().for_each(|record| drop(run(&mut fold, &mut items, record)));
            later.iter().for_each(|record| drop(fold.replay_sent(record)));
            let asked = fold.caught_up();
            let asked: Vec<&str> = asked.iter().filter_map(|r| r["params"]["modeId"].as_str().or(r["params"]["value"].as_str())).collect();
            assert_eq!(asked, asks, "{name}");
        }
    }

    #[test]
    fn what_the_person_picks_before_the_session_opens_goes_once_and_nothing_older_replaces_it() {
        let option = |id: &str, category: &str, now: &str| json!({ "id": id, "category": category, "currentValue": now, "options": [{ "value": now }] });
        let opened = json!({ "id": 2, "result": {
            "modes": { "currentModeId": "default", "availableModes": [{ "id": "default" }, { "id": "yolo" }, { "id": "plan" }] },
            "configOptions": [option("m", "model", "fast"), option("t", "thought_level", "low")],
        } });
        for catching_up in [false, true] {
            let mut fold = Fold::new("gemini", Some("s-1".into()), "/w");
            fold.next = 100;
            fold.catching_up = catching_up;
            fold.wanted = Wanted { mode: Some("yolo".into()), model: Some("smart".into()), effort: Some("high".into()) };
            let mut items = Transcript::default();
            fold.replay_sent(&json!({ "id": 2, "method": "session/load", "params": { "sessionId": "s-1" } }));
            assert!(fold.set_mode("plan").is_empty() && fold.choose(Some("own"), Some("max")).is_empty(), "nobody to ask yet");
            if catching_up {
                for (id, method) in [(3, "session/set_mode"), (4, "session/set_config_option"), (5, "session/prompt")] {
                    fold.replay_sent(&json!({ "id": id, "method": method, "params": { "modeId": "yolo", "configId": "m" } }));
                }
            }
            let (_, _, mut out) = run(&mut fold, &mut items, opened.clone());
            assert_eq!(fold.take_news().mode, None, "the mode the agent is about to leave is no news");
            out.extend(fold.caught_up());
            let asked: Vec<&str> = out.iter().filter_map(|r| r["params"]["modeId"].as_str().or(r["params"]["value"].as_str())).collect();
            assert_eq!(asked, ["plan", "own", "max"], "{catching_up}");

            run(&mut fold, &mut items, json!({ "id": out[0]["id"], "error": { "message": "no such mode" } }));
            let news = fold.take_news();
            assert_eq!((news.mode.as_deref(), news.refused), (Some("default"), Some((Refused::Mode, "no such mode".into()))), "the mode it has");
        }
    }

    /// The options of an agent that offers its modes only there, as OpenCode does.
    fn with_mode(mode: &str, model: &str) -> Value {
        json!([
            { "id": "m", "category": "model", "currentValue": model, "options": [{ "value": "fast" }, { "value": "smart" }] },
            { "id": "agent", "category": "mode", "currentValue": mode, "options": [{ "value": "build", "name": "Build", "description": "Edits files" }, { "group": "g", "name": "G", "options": [{ "value": "plan" }] }] },
        ])
    }

    fn opened_with(result: Value, wanted: Wanted) -> (Fold, Transcript, Vec<Value>) {
        let mut fold = Fold::new("opencode", None, "/w");
        fold.wanted = wanted;
        let mut items = Transcript::default();
        fold.start();
        run(&mut fold, &mut items, json!({ "id": 1, "result": { "agentCapabilities": {} } }));
        let (_, _, out) = run(&mut fold, &mut items, json!({ "id": 2, "result": result }));
        (fold, items, out)
    }

    #[test]
    fn modes_that_are_only_a_config_option_are_offered_and_set_through_it() {
        let wanted = Wanted { mode: Some("plan".into()), model: Some("smart".into()), effort: None };
        let (mut fold, mut items, out) = opened_with(json!({ "sessionId": "s-1", "configOptions": with_mode("build", "fast") }), wanted);
        let news = fold.take_news();
        let modes: Vec<(String, String, String)> = news.modes.unwrap().into_iter().map(|m| (m.value, m.label, m.hint)).collect();
        assert_eq!(modes, [("build".into(), "Build".into(), "Edits files".into()), ("plan".into(), "plan".into(), String::new())]);
        assert_eq!(news.mode, None, "the mode the agent is about to leave is no news");
        let asked: Vec<&Value> = out.iter().map(|r| &r["params"]).collect();
        assert!(out.iter().all(|r| r["method"] == "session/set_config_option"), "{out:?}");
        assert_eq!(asked, [&json!({ "sessionId": "s-1", "configId": "agent", "value": "plan" }), &json!({ "sessionId": "s-1", "configId": "m", "value": "smart" })]);

        run(&mut fold, &mut items, json!({ "id": out[0]["id"], "result": { "configOptions": with_mode("plan", "fast") } }));
        assert_eq!(fold.take_news().mode.as_deref(), Some("plan"));
        run(&mut fold, &mut items, json!({ "id": out[1]["id"], "result": { "configOptions": with_mode("plan", "smart") } }));
        let news = fold.take_news();
        assert_eq!((news.mode, news.model.as_deref()), (None, Some("smart")), "a mode that did not move is no news");

        let pick = fold.set_mode("build");
        assert_eq!((pick.len(), pick[0]["params"]["configId"].as_str(), pick[0]["params"]["value"].as_str()), (1, Some("agent"), Some("build")));
        run(&mut fold, &mut items, json!({ "id": pick[0]["id"], "error": { "message": "no such mode" } }));
        let news = fold.take_news();
        assert_eq!((news.mode.as_deref(), news.refused, news.refused_pick.is_none()), (Some("plan"), Some((Refused::Mode, "no such mode".into())), true), "the mode it has, and nothing of the model");
    }

    #[test]
    fn a_config_option_update_moves_the_mode_only_when_the_option_holds_the_modes() {
        let moved = |mode: &str| update(json!({ "sessionUpdate": "config_option_update", "configOptions": with_mode(mode, "fast") }));
        let (mut fold, mut items, _) = opened_with(json!({ "sessionId": "s-1", "configOptions": with_mode("build", "fast") }), Wanted::default());
        assert_eq!(fold.take_news().mode.as_deref(), Some("build"));
        run(&mut fold, &mut items, moved("build"));
        assert_eq!(fold.take_news().mode, None);
        run(&mut fold, &mut items, moved("plan"));
        assert_eq!(fold.take_news().mode.as_deref(), Some("plan"));

        let modes = json!({ "currentModeId": "build", "availableModes": [{ "id": "build" }, { "id": "plan" }] });
        let (mut fold, mut items, _) = opened_with(json!({ "sessionId": "s-1", "modes": modes, "configOptions": with_mode("build", "fast") }), Wanted::default());
        assert_eq!(fold.take_news().modes.map(|m| m.len()), Some(2));
        run(&mut fold, &mut items, moved("plan"));
        let news = fold.take_news();
        assert!(news.mode.is_none() && news.modes.is_none(), "`modes` count when the agent sends both");
        assert_eq!(fold.set_mode("plan")[0]["method"], "session/set_mode");
    }

    #[test]
    fn a_replay_asks_for_a_mode_of_a_config_option_unless_a_daemon_asked_or_the_agent_changed_it() {
        let sent = |config: &str, value: &str| json!({ "id": 3, "method": "session/set_config_option", "params": { "configId": config, "value": value } });
        let says = |mode: &str| update(json!({ "sessionUpdate": "config_option_update", "configOptions": with_mode(mode, "fast") }));
        for (name, before, after, later, asks) in [
            ("nothing else", None, None, None, &["plan", "smart"][..]),
            ("told the same again", None, Some(says("build")), None, &["plan", "smart"]),
            ("the agent moved its mode", None, Some(says("own")), None, &["smart"]),
            ("a daemon asked for the mode at the answer", Some(sent("agent", "plan")), None, None, &["smart"]),
            ("a daemon asked for the model at the answer", Some(sent("m", "smart")), None, None, &["plan"]),
            ("a daemon asked for the mode later", None, None, Some(sent("agent", "plan")), &["smart"]),
        ] {
            let mut fold = Fold::new("opencode", Some("s-1".into()), "/w");
            fold.catching_up = true;
            fold.wanted = Wanted { mode: Some("plan".into()), model: Some("smart".into()), effort: None };
            let mut items = Transcript::default();
            fold.replay_sent(&json!({ "id": 2, "method": "session/load", "params": { "sessionId": "s-1" } }));
            before.iter().for_each(|record| drop(fold.replay_sent(record)));
            // What the agent says while it still loads is part of the opening.
            run(&mut fold, &mut items, says("own"));
            assert_eq!(fold.take_news().mode, None, "{name}: a restart now would lose the mode to ask for");
            let (_, _, out) = run(&mut fold, &mut items, json!({ "id": 2, "result": { "configOptions": with_mode("build", "fast") } }));
            assert!(out.is_empty(), "{name}: {out:?}");
            fold.take_news();
            after.into_iter().for_each(|record| drop(run(&mut fold, &mut items, record)));
            later.iter().for_each(|record| drop(fold.replay_sent(record)));
            let asked = fold.caught_up();
            let asked: Vec<&str> = asked.iter().filter_map(|r| r["params"]["value"].as_str()).collect();
            assert_eq!(asked, asks, "{name}");
            if before.is_some() || later.is_some() {
                run(&mut fold, &mut items, json!({ "id": 3, "error": { "message": "no" } }));
                let refused = fold.take_news().refused.map(|(what, _)| what);
                assert_eq!(refused, Some(if asks == ["plan"] { Refused::Model } else { Refused::Mode }), "{name}: the answer to a replayed request");
            }
        }
    }

    fn answer(fold: &mut Fold, items: &mut Transcript, sent: &Value, result: Value) {
        run(fold, items, json!({ "id": sent["id"], "result": result }));
    }

    fn on_record(fold: &Fold) -> (Option<&str>, Option<&str>) {
        (fold.on_record.mode.as_deref(), fold.on_record.model.as_deref())
    }

    #[test]
    fn a_setting_is_on_record_once_the_agent_answered_a_message_that_went_out_with_it() {
        let options = |mode: &str| json!({ "configOptions": with_mode(mode, "fast") });
        let start = || opened_with(json!({ "sessionId": "s-1", "configOptions": with_mode("build", "fast") }), Wanted::default());
        let (ended, none) = (json!({ "stopReason": "end_turn" }), Attachments::default());

        let (mut fold, mut items, _) = start();
        assert_eq!(on_record(&fold), (Some("build"), Some("fast")), "what the session opened with");
        let pick = fold.set_mode("plan").remove(0);
        let prompt = fold.prompt("s-1", "go", &none);
        assert_eq!(on_record(&fold), (None, Some("fast")), "the agent may have filed it or not");
        answer(&mut fold, &mut items, &pick, options("plan"));
        let in_turn = fold.set_mode("build").remove(0);
        answer(&mut fold, &mut items, &in_turn, options("build"));
        answer(&mut fold, &mut items, &prompt, ended.clone());
        assert_eq!(on_record(&fold), (Some("plan"), Some("fast")), "not the pick from during the turn");

        for (name, result) in [("cut off", json!({ "result": { "stopReason": "cancelled" } })), ("failed", json!({ "error": { "message": "no" } }))] {
            let (mut fold, mut items, _) = start();
            let pick = fold.set_mode("plan").remove(0);
            answer(&mut fold, &mut items, &pick, options("plan"));
            let prompt = fold.prompt("s-1", "go", &none);
            let mut record = result;
            record["id"] = prompt["id"].clone();
            run(&mut fold, &mut items, record);
            assert_eq!(on_record(&fold), (None, Some("fast")), "{name}");
        }

        let (mut fold, mut items, _) = start();
        let command = fold.prompt("s-1", "/compact", &none);
        answer(&mut fold, &mut items, &command, ended.clone());
        assert_eq!(on_record(&fold), (None, None), "a command can change any");

        let (mut fold, mut items, _) = start();
        let pick = fold.set_mode("plan").remove(0);
        let prompt = fold.prompt("s-1", "go", &none);
        run(&mut fold, &mut items, json!({ "id": pick["id"], "error": { "message": "no such mode" } }));
        answer(&mut fold, &mut items, &prompt, ended.clone());
        assert_eq!(on_record(&fold), (None, Some("fast")), "the agent refused the mode");

        let (mut fold, mut items, _) = start();
        let prompt = fold.prompt("s-1", "go", &none);
        run(&mut fold, &mut items, update(json!({ "sessionUpdate": "config_option_update", "configOptions": with_mode("plan", "fast") })));
        answer(&mut fold, &mut items, &prompt, ended.clone());
        assert_eq!(on_record(&fold), (None, Some("fast")), "the agent moved by itself");

        let (mut fold, mut items, _) = start();
        let prompt = fold.prompt("s-1", "go", &none);
        run(&mut fold, &mut items, update(json!({ "sessionUpdate": "current_mode_update", "currentModeId": "plan" })));
        answer(&mut fold, &mut items, &prompt, ended.clone());
        assert_eq!(on_record(&fold), (None, Some("fast")), "the agent moved by itself and told only its mode");

        let (mut fold, mut items, _) = start();
        let pick = fold.choose(Some("smart"), None).remove(0);
        let prompt = fold.prompt("s-1", "go", &none);
        run(&mut fold, &mut items, json!({ "id": pick["id"], "error": { "message": "no such model" } }));
        answer(&mut fold, &mut items, &prompt, ended);
        assert_eq!(on_record(&fold), (Some("build"), None), "the agent refused the model");
    }

    #[test]
    fn an_effort_that_the_agent_changed_with_the_model_is_not_on_record() {
        let options = |model: &str, effort: &str| json!({ "configOptions": [{ "id": "m", "category": "model", "currentValue": model, "options": [{ "value": "fast" }, { "value": "smart" }] }, { "id": "e", "category": "thought_level", "currentValue": effort, "options": [{ "value": "low" }, { "value": "high" }] }] });
        let mut opened = options("fast", "high");
        opened["sessionId"] = json!("s-1");
        let (mut fold, mut items, _) = opened_with(opened, Wanted::default());
        let pick = fold.choose(Some("smart"), None).remove(0);
        let prompt = fold.prompt("s-1", "go", &Attachments::default());
        answer(&mut fold, &mut items, &pick, options("smart", "low"));
        answer(&mut fold, &mut items, &prompt, json!({ "stopReason": "end_turn" }));
        assert_eq!((fold.on_record.model.as_deref(), fold.on_record.effort.as_deref()), (Some("smart"), None));
    }

    #[test]
    fn a_replay_finds_the_settings_on_record_also_for_a_prompt_noted_before_the_opening_answer() {
        let sent = |id: u64, method: &str, params: Value| json!({ "id": id, "method": method, "params": params });
        let mut fold = Fold::new("opencode", Some("s-1".into()), "/w");
        fold.catching_up = true;
        let mut items = Transcript::default();
        fold.replay_sent(&sent(2, "session/load", json!({ "sessionId": "s-1" })));
        fold.replay_sent(&sent(3, "session/set_config_option", json!({ "configId": "agent", "value": "plan" })));
        fold.replay_sent(&sent(4, "session/prompt", json!({ "prompt": [{ "type": "text", "text": "go" }] })));
        fold.replay_sent(&sent(5, "session/set_config_option", json!({ "configId": "m", "value": "smart" })));
        run(&mut fold, &mut items, json!({ "id": 2, "result": { "configOptions": with_mode("build", "fast") } }));
        assert_eq!(on_record(&fold), (None, Some("fast")));
        run(&mut fold, &mut items, json!({ "id": 3, "result": { "configOptions": with_mode("plan", "fast") } }));
        run(&mut fold, &mut items, json!({ "id": 4, "result": { "stopReason": "end_turn" } }));
        assert_eq!(on_record(&fold), (Some("plan"), Some("fast")), "the model was picked after the prompt");
        let told = fold.take_on_record().expect("it has not told them yet");
        assert_eq!((told.conversation.as_str(), told.values.mode.as_deref()), ("s-1", Some("plan")));
        assert_eq!(fold.take_on_record(), None, "told once");
        fold.agent = "gemini";
        fold.told_on_record = None;
        assert_eq!(fold.take_on_record(), None, "nobody knows what gemini opens with");
    }

    /// A fold whose agent tells its config options before it answers `session/new`.
    fn opening_with_a_mode_option() -> (Fold, Transcript) {
        let mut fold = Fold::new("opencode", None, "/w");
        let mut items = Transcript::default();
        fold.start();
        run(&mut fold, &mut items, json!({ "id": 1, "result": { "agentCapabilities": {} } }));
        run(&mut fold, &mut items, update(json!({ "sessionUpdate": "config_option_update", "configOptions": with_mode("build", "fast") })));
        (fold, items)
    }

    #[test]
    fn a_mode_picked_while_the_session_opens_goes_once_to_the_config_option() {
        let (mut fold, mut items) = opening_with_a_mode_option();
        assert!(fold.set_mode("plan").is_empty(), "nobody to ask yet");
        let (_, _, mut out) = run(&mut fold, &mut items, json!({ "id": 2, "result": { "sessionId": "s-1", "configOptions": with_mode("build", "fast") } }));
        out.extend(fold.caught_up());
        assert_eq!(out.iter().filter_map(|r| r["params"]["value"].as_str()).collect::<Vec<_>>(), ["plan"]);
    }

    #[test]
    fn modes_replace_a_config_option_that_the_agent_told_before_the_session_opened() {
        let (mut fold, mut items) = opening_with_a_mode_option();
        let modes = json!({ "currentModeId": "build", "availableModes": [{ "id": "build" }, { "id": "plan" }] });
        run(&mut fold, &mut items, json!({ "id": 2, "result": { "sessionId": "s-1", "modes": modes, "configOptions": with_mode("build", "fast") } }));
        assert_eq!(fold.set_mode("plan")[0]["method"], "session/set_mode");
    }

    #[test]
    fn the_answer_to_a_mode_change_brings_the_other_options() {
        let (mut fold, mut items, _) = opened_with(json!({ "sessionId": "s-1", "configOptions": with_mode("build", "fast") }), Wanted::default());
        fold.take_news();
        let out = fold.set_mode("plan");
        run(&mut fold, &mut items, json!({ "id": out[0]["id"], "result": { "configOptions": with_mode("plan", "smart") } }));
        assert_eq!(fold.take_news().model.as_deref(), Some("smart"));
    }

    /// The agent takes the earlier request after its opening answer, so a pick of the setting it has now must go out too.
    #[test]
    fn a_pick_during_a_replay_goes_out_while_an_earlier_request_for_another_value_is_open() {
        let mode_only = json!({ "currentModeId": "build", "availableModes": [{ "id": "build" }, { "id": "plan" }] });
        for (name, result, sent) in [
            ("option", json!({ "configOptions": with_mode("build", "fast") }), json!({ "id": 3, "method": "session/set_config_option", "params": { "configId": "agent", "value": "plan" } })),
            ("modes", json!({ "modes": mode_only, "configOptions": with_mode("build", "fast") }), json!({ "id": 3, "method": "session/set_mode", "params": { "modeId": "plan" } })),
        ] {
            let mut fold = Fold::new("opencode", Some("s-1".into()), "/w");
            fold.catching_up = true;
            fold.wanted = Wanted { mode: Some("plan".into()), model: Some("smart".into()), effort: None };
            let mut items = Transcript::default();
            fold.replay_sent(&json!({ "id": 2, "method": "session/load", "params": { "sessionId": "s-1" } }));
            fold.replay_sent(&sent);
            fold.replay_sent(&json!({ "id": 4, "method": "session/set_config_option", "params": { "configId": "m", "value": "smart" } }));
            assert!(fold.set_mode("build").is_empty() && fold.choose(Some("fast"), None).is_empty(), "nobody to ask yet");
            run(&mut fold, &mut items, json!({ "id": 2, "result": result }));
            let asked = fold.caught_up();
            let asked: Vec<&str> = asked.iter().filter_map(|r| r["params"]["modeId"].as_str().or(r["params"]["value"].as_str())).collect();
            assert_eq!(asked, ["build", "fast"], "{name}");
        }
    }

    #[test]
    fn a_mode_option_that_changes_or_goes_away_leaves_no_stale_modes() {
        let says = |options: Value| update(json!({ "sessionUpdate": "config_option_update", "configOptions": options }));
        let mode = |now: &str, choices: &[&str]| json!({ "id": "agent", "category": "mode", "currentValue": now, "options": choices.iter().map(|c| json!({ "value": c })).collect::<Vec<_>>() });
        let offered = |news: &ModelNews| news.modes.as_ref().map(|modes| modes.iter().map(|m| m.value.clone()).collect::<Vec<_>>());
        for gone in [json!([]), json!([mode("own", &[])])] {
            let (mut fold, mut items, _) = opened_with(json!({ "sessionId": "s-1", "configOptions": [mode("own", &["build", "own"])] }), Wanted::default());
            assert_eq!(fold.take_news().mode.as_deref(), Some("own"));
            run(&mut fold, &mut items, says(json!([mode("build", &["build"])])));
            let news = fold.take_news();
            assert_eq!((offered(&news), news.mode.as_deref()), (Some(vec!["build".to_owned()]), Some("build")), "the agent's own mode was removed");
            run(&mut fold, &mut items, says(gone.clone()));
            assert_eq!(offered(&fold.take_news()), Some(Vec::new()), "{gone}");
            run(&mut fold, &mut items, says(json!([mode("build", &["build", "plan"])])));
            let news = fold.take_news();
            assert_eq!((offered(&news).map(|m| m.len()), news.mode.as_deref()), (Some(2), Some("build")), "offered again");
        }
    }

    #[test]
    fn a_program_enters_acp_mode_and_resumes_in_its_terminal_by_its_own_flag() {
        let gemini = named("gemini").unwrap();
        assert_eq!(gemini.acp_line("gemini --model x"), "gemini --acp --model x");
        assert_eq!(named("opencode").unwrap().acp_line("/opt/bin/opencode"), "/opt/bin/opencode acp");
        assert_eq!(gemini.terminal_line("gemini --resume old --model x", "s-1"), "gemini --model x --resume s-1");
        assert_eq!(gemini.tool_kind("Execute"), Some(ToolKind::Shell));
        assert_eq!(gemini.tool_kind("think"), None);
        assert!(named("claude").is_none(), "claude keeps its native adapter");
    }

    #[test]
    fn only_a_login_error_on_a_load_opens_no_new_session_and_waiting_messages_stay_out_of_sight_until_one_opens() {
        for code in [AUTH_REQUIRED, -32603] {
            let mut fold = Fold::new("gemini", Some("s-old".into()), "/w");
            let mut items = Transcript::default();
            fold.start();
            run(&mut fold, &mut items, json!({ "id": 1, "result": { "agentCapabilities": { "loadSession": true } } }));
            let (_, signal, out) = run(&mut fold, &mut items, json!({ "id": 2, "error": { "code": code, "message": "no" } }));
            assert!(fold.loads_history(), "{code}");
            if code == AUTH_REQUIRED {
                assert!(matches!(signal, Signal::NotOpened { .. }) && out.is_empty(), "{signal:?} {out:?}");
                continue;
            }
            assert_eq!((signal, out[0]["method"].as_str()), (Signal::None, Some("session/new")));
            run(&mut fold, &mut items, json!({ "id": 3, "result": { "sessionId": "s-new" } }));
            assert!(!fold.loads_history(), "an open session has nothing more to load");
        }
    }

    #[test]
    fn an_auth_error_keeps_what_the_agent_said_when_that_is_more_than_the_codes_own_name() {
        let error = |message: &str| Fold::new("gemini", None, "/w").refusal(&json!({ "code": AUTH_REQUIRED, "message": message }));
        assert_eq!(error("Authentication required"), "gemini needs a login: switch to its terminal and log in there, then send again.");
        assert_eq!(error("cannot reach the login server"), "gemini needs a login: switch to its terminal and log in there, then send again. It said: cannot reach the login server");
    }

    #[test]
    fn a_permission_that_asks_for_more_than_its_row_shows_is_the_hosts() {
        let once = json!([{ "optionId": "yes", "kind": "allow_once" }, { "optionId": "no", "kind": "reject_once" }]);
        let asked = |call: Value, extra: Value| {
            let (mut fold, mut items) = opened();
            let mut params = json!({ "sessionId": "s", "toolCall": call, "options": once });
            params.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            run(&mut fold, &mut items, json!({ "jsonrpc": "2.0", "id": 7, "method": "session/request_permission", "params": params }));
            items.get("c1").unwrap().tool.as_ref().unwrap().host_only
        };
        let diff = |path: &str| json!({ "type": "diff", "path": path, "oldText": "a", "newText": "b" });
        let text = json!({ "type": "content", "content": { "type": "text", "text": "runs ls" } });
        let shown = json!({ "toolCallId": "c1", "kind": "execute", "title": "ls", "rawInput": { "command": "ls" }, "content": [text.clone(), diff("/w/a")], "locations": [{ "path": "/w/a" }] });
        assert!(!asked(shown, json!({})), "everything is in the row");
        for (call, extra) in [
            (json!({ "toolCallId": "c1", "kind": "edit", "content": [diff("/w/a"), diff("/w/b")] }), json!({})),
            (json!({ "toolCallId": "c1", "kind": "execute", "content": [{ "type": "terminal", "terminalId": "t1" }] }), json!({})),
            (json!({ "toolCallId": "c1", "kind": "read", "content": [{ "type": "content", "content": { "type": "image", "data": "", "mimeType": "image/png" } }] }), json!({})),
            (json!({ "toolCallId": "c1", "kind": "execute", "sandbox": "off" }), json!({})),
            (json!({ "toolCallId": "c1", "kind": "execute" }), json!({ "network": "allow" })),
        ] {
            assert!(asked(call.clone(), extra.clone()), "{call} {extra} is more than the row shows");
        }
    }

    #[test]
    fn a_guest_picks_only_the_once_options_and_never_a_mode_switch() {
        use super::adapter::GuestAnswer;
        let (mut fold, mut items) = opened();
        let options = json!([
            { "optionId": "yes-always", "name": "Always allow", "kind": "allow_always" },
            { "optionId": "yes", "name": "Allow", "kind": "allow_once" },
            { "optionId": "no-always", "name": "Never", "kind": "reject_always" },
        ]);
        run(&mut fold, &mut items, json!({ "jsonrpc": "2.0", "id": 7, "method": "session/request_permission", "params": { "toolCall": { "toolCallId": "c1", "kind": "edit" }, "options": options } }));
        let tool = items.get("c1").unwrap().tool.clone().unwrap();
        assert!(!tool.host_only);
        let first = held(&fold, &items, "c1", "7");
        let allow = GuestAnswer { allow: true, ..GuestAnswer::default() };
        assert_eq!(fold.guest_answer("7", &first, &tool, &allow).unwrap()["result"]["outcome"]["optionId"], "yes", "never allow_always");
        assert!(fold.guest_answer("7", &first, &tool, &GuestAnswer::default()).is_err(), "no reject for this call alone, so a guest cannot pick reject_always");

        let only_always = json!([{ "optionId": "yes-always", "kind": "allow_always" }, { "optionId": "no", "kind": "reject_once" }]);
        run(
            &mut fold,
            &mut items,
            json!({ "jsonrpc": "2.0", "id": 8, "method": "session/request_permission", "params": { "toolCall": { "toolCallId": "c2", "kind": "edit" }, "options": only_always } }),
        );
        let tool = items.get("c2").unwrap().tool.clone().unwrap();
        assert!(tool.host_only, "an agent that offers only allow_always is the host's to allow");
        let second = held(&fold, &items, "c2", "8");
        assert!(fold.guest_answer("8", &second, &tool, &allow).is_err());
        assert_eq!(fold.guest_answer("8", &second, &tool, &GuestAnswer::default()).unwrap()["result"]["outcome"]["optionId"], "no");

        let once = json!([{ "optionId": "yes", "kind": "allow_once" }, { "optionId": "no", "kind": "reject_once" }]);
        run(
            &mut fold,
            &mut items,
            json!({ "jsonrpc": "2.0", "id": 9, "method": "session/request_permission", "params": { "toolCall": { "toolCallId": "c3", "kind": "switch_mode" }, "options": once } }),
        );
        let tool = items.get("c3").unwrap().tool.clone().unwrap();
        assert!(tool.host_only);
        assert!(fold.guest_answer("9", &held(&fold, &items, "c3", "9"), &tool, &allow).is_err(), "a guest never switches the agent's mode");
    }
}
