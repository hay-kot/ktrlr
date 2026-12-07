//! The conversation view (experimental): a session's agent run through its CLI's structured mode, so a client draws
//! messages, tool calls and approvals instead of a terminal (`.hive/design-docs/2026-12-07-rich-chat-view.md`).
//!
//! One process holds a conversation at a time. `conversation.switch` hands it over: to the conversation view it closes
//! the agent terminal, and the next send starts the structured process with `--resume`; back to the terminal it ends
//! that process and starts the agent terminal with its resume line. The agent's own transcript on disk is the record,
//! so a daemon restart loses nothing: the next send resumes.
//!
//! The process is a pipe child of this daemon, on the session's machine, like the session's terminals belong to that
//! machine's core. Each CLI has an adapter: claude (`claude.rs`), codex (`codex.rs`, coding sessions only: a chat's
//! workspace command is a template codex has no resume form for) and pi (`pi.rs`).

pub(crate) mod claude;
pub(crate) mod codex;
pub(crate) mod pi;

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ktrlr_ops::agent::conversation::{AgentView, ConversationAnswer, ConversationAnswerIn, ConversationInterrupt, ConversationSend, ConversationSendIn, ConversationShow, ConversationStatus, ConversationSwitch, ConversationView, ConversationViewIn, Item, ItemKind, ToolStatus, VIEW_PROP};
use ktrlr_ops::core::terminals::{SendText, SentOut};
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use serde_json::{Value, json};
use sessions::view::Role;
use sessions::{Kind, Session, State as SessionState};

use crate::agent_sessions::{self, agent_name, publish, resolve, run_spec, update_record};
use crate::{Inner, Router, State, lock};

/// How often a growing text item goes out while it streams. A turn streams hundreds of deltas; clients only need to keep up with reading.
const STREAM_PUBLISH: Duration = Duration::from_millis(50);
/// How much of the process's stderr a failure keeps for its notice.
const STDERR_TAIL: usize = 2048;

/// A conversation's items in order, with an index by id.
#[derive(Default, Clone)]
pub(crate) struct Transcript {
    pub(crate) items: Vec<Item>,
    index: HashMap<String, usize>,
}

impl Transcript {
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

    fn get(&self, id: &str) -> Option<&Item> {
        self.index.get(id).map(|at| &self.items[*at])
    }
}

/// What one record asks of the runtime besides changing items.
#[derive(Debug, PartialEq)]
pub(crate) enum Signal {
    None,
    /// A turn ended.
    TurnDone { error: Option<String> },
    /// A tool waits for an answer: (request id, tool item id).
    Asking { request: String, tool: String },
    /// The conversation's id, as the agent reports it. codex picks it, so it can differ from the session's.
    SessionId(String),
}

/// The CLIs with a structured mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Agent {
    Claude,
    Codex,
    Pi,
}

impl Agent {
    fn as_str(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
            Agent::Pi => "pi",
        }
    }

    /// The adapter for a session's agent command, if it has one.
    fn of(session: &Session, command: &str) -> Option<Agent> {
        match (program(command).as_str(), session.kind) {
            ("claude", _) => Some(Agent::Claude),
            ("codex", Kind::Code) => Some(Agent::Codex),
            ("pi", _) => Some(Agent::Pi),
            _ => None,
        }
    }
}

/// One process's side of its CLI's protocol: folds what it says into items and writes what we say.
enum Driver {
    Claude(claude::Fold),
    Codex(codex::Fold),
    Pi(pi::Fold),
}

impl Driver {
    fn apply(&mut self, items: &mut Transcript, record: &Value) -> (Vec<String>, Signal, Vec<Value>) {
        match self {
            Driver::Claude(fold) => {
                let (changed, signal) = fold.apply(items, record);
                (changed, signal, Vec::new())
            }
            Driver::Codex(fold) => fold.apply(items, record),
            Driver::Pi(fold) => fold.apply(items, record),
        }
    }

    fn send(&mut self, text: &str) -> Vec<Value> {
        match self {
            Driver::Claude(_) => vec![claude::user_message(text)],
            Driver::Codex(fold) => fold.send(text),
            Driver::Pi(fold) => fold.send(text),
        }
    }

    /// `held` is what `asking` kept for the request: claude's tool input, codex's request id.
    fn answer(&self, request: &str, held: &Value, allow: bool, message: Option<&str>) -> Value {
        match self {
            Driver::Claude(_) => claude::answer(request, held, allow, message),
            Driver::Codex(_) => codex::answer(held, allow),
            // pi never asks, so nothing is held to answer; the runtime refuses an answer before it gets here.
            Driver::Pi(_) => Value::Null,
        }
    }

    fn interrupt(&mut self) -> Option<Value> {
        match self {
            Driver::Claude(_) => Some(claude::interrupt(&format!("interrupt-{}", REQUESTS.fetch_add(1, Ordering::Relaxed)))),
            Driver::Codex(fold) => fold.interrupt(),
            Driver::Pi(fold) => fold.interrupt(),
        }
    }

    /// What an answer to `request` needs later, kept when the tool asks.
    fn held_for(&self, request: &str, tool_input: Value) -> Value {
        match self {
            Driver::Claude(_) => tool_input,
            Driver::Codex(_) => serde_json::from_str(request).unwrap_or(Value::Null),
            Driver::Pi(_) => Value::Null,
        }
    }
}

/// A running structured process. `generation` tells its reader thread apart from a later process of the same session.
struct Process {
    stdin: Arc<Mutex<ChildStdin>>,
    child: Arc<Mutex<Child>>,
    generation: u64,
}

#[derive(Default)]
struct Conversation {
    transcript: Transcript,
    /// The transcript was read from the agent's file, so it holds the earlier turns.
    loaded: bool,
    status: ConversationStatus,
    error: Option<String>,
    agent: Option<Agent>,
    process: Option<Process>,
    /// The running process's protocol state; replaced with each process.
    driver: Option<Driver>,
    /// Open approvals: request id to what the answer needs (`Driver::held_for`).
    asking: BTreeMap<String, Value>,
    /// When each streaming item last went out.
    sent_at: HashMap<String, Instant>,
}

/// Every session's conversation runtime on this machine, under the state lock.
#[derive(Default)]
pub struct Conversations {
    by_session: BTreeMap<String, Conversation>,
}

impl Conversations {
    /// The status a session in the conversation view shows, as an agent terminal's status word.
    pub(crate) fn session_status(&self, session: &str) -> Option<&'static str> {
        self.by_session.get(session).and_then(|c| c.status.session_status())
    }

    pub(crate) fn forget(&mut self, session: &str) {
        if let Some(conversation) = self.by_session.remove(session) {
            stop_process(conversation.process);
        }
    }
}

static GENERATION: AtomicU64 = AtomicU64::new(1);
static REQUESTS: AtomicU64 = AtomicU64::new(1);

/// The agent command a session runs: its launch agent, or a chat's workspace command.
fn agent_command(inner: &Arc<Inner>, session: &Session) -> Result<String, RpcError> {
    match session.kind {
        Kind::Code => Ok(session.launch.agent.clone().unwrap_or_else(|| agent_sessions::DEFAULT_AGENT.to_owned())),
        Kind::Chat => crate::chats::command(inner, session),
    }
}

fn program(command: &str) -> String {
    agent_name(command).to_lowercase()
}

fn claude_config_dir(inner: &Inner) -> Option<PathBuf> {
    inner.options.claude_config_dir.clone().or_else(crate::chats::claude_config_dir_from_env)
}

fn codex_home(inner: &Inner) -> Option<PathBuf> {
    inner.options.codex_home.clone().or_else(codex::home_from_env)
}

fn pi_sessions_dir(inner: &Inner) -> Option<PathBuf> {
    inner.options.pi_sessions_dir.clone().or_else(pi::sessions_dir_from_env)
}

/// The conversation entry of a session, remembering which agent it runs.
fn entry<'a>(state: &'a mut State, session: &str, agent: Agent) -> &'a mut Conversation {
    let conversation = state.conversations.by_session.entry(session.to_owned()).or_default();
    conversation.agent = Some(agent);
    conversation
}

fn agent_word(state: &State, session: &str) -> &'static str {
    state.conversations.by_session.get(session).and_then(|c| c.agent).map_or("", Agent::as_str)
}

fn view_of(state: &State, session: &Session, agent: &str, with_items: bool) -> ConversationView {
    let conversation = state.conversations.by_session.get(&session.id);
    ConversationView {
        session: session.id.clone(),
        machine: session.machine.clone(),
        view: AgentView::of(&session.props),
        status: conversation.map(|c| c.status).unwrap_or_default(),
        agent: agent.to_owned(),
        agent_session_id: session.agent_session_id.clone(),
        items: if with_items { conversation.map(|c| c.transcript.items.clone()).unwrap_or_default() } else { Vec::new() },
        error: conversation.and_then(|c| c.error.clone()),
    }
}

fn publish_changed(state: &mut State, session: &Session) {
    let view = view_of(state, session, agent_word(state, &session.id), false);
    state.hub.publish(Topic::Sessions, "conversation.changed", serde_json::to_value(view).expect("a view is JSON"));
    let current = session.clone();
    publish(state, &current, "session.updated");
}

fn publish_item(state: &mut State, session: &str, item: &Item) {
    state.hub.publish(Topic::Sessions, "conversation.item", json!({ "session": session, "machine": sessions::LOCAL_MACHINE, "item": item }));
}

/// Reads the conversation's earlier turns into the session's conversation, once: claude's from its transcript file;
/// codex's come with `thread/resume`, so its process starts now.
fn load(inner: &Arc<Inner>, session: &Session, command: &str, agent: Agent) -> Result<(), RpcError> {
    if inner.state().conversations.by_session.get(&session.id).is_some_and(|c| c.loaded) {
        return Ok(());
    }
    if agent == Agent::Codex {
        entry(&mut inner.state(), &session.id, agent).loaded = true;
        if session.agent_session_id.as_deref().is_some_and(|id| has_transcript(inner, session, agent, id)) {
            ensure_process(inner, session, command, agent)?;
        }
        return Ok(());
    }
    let mut transcript = Transcript::default();
    if agent == Agent::Pi {
        if let (Some(id), Some(dir)) = (&session.agent_session_id, pi_sessions_dir(inner))
            && let Some(file) = pi::session_file(&dir, &session.path, id)
            && let Ok(text) = std::fs::read_to_string(&file)
        {
            transcript = pi::load(&text);
        }
    } else if let (Some(id), Some(config)) = (&session.agent_session_id, claude_config_dir(inner))
        && let Some(file) = claude::transcript_file(&config, &session.path, id)
        && let Ok(text) = std::fs::read_to_string(&file)
    {
        let mut fold = claude::Fold::default();
        for line in text.lines() {
            if let Ok(record) = serde_json::from_str::<Value>(line) {
                fold.apply(&mut transcript, &record);
            }
        }
        for item in &mut transcript.items {
            item.streaming = false;
            if let Some(tool) = item.tool.as_mut().filter(|t| matches!(t.status, ToolStatus::Running | ToolStatus::Asking)) {
                tool.status = ToolStatus::Done;
                tool.request = None;
            }
        }
    }
    let mut state = inner.state();
    let conversation = entry(&mut state, &session.id, agent);
    if !conversation.loaded {
        conversation.transcript = transcript;
        conversation.loaded = true;
    }
    Ok(())
}

fn show(inner: &Arc<Inner>, reference: &str) -> Result<ConversationView, RpcError> {
    let session = resolve(&inner.state(), reference)?;
    let command = agent_command(inner, &session).unwrap_or_default();
    let agent = Agent::of(&session, &command);
    if let Some(agent) = agent.filter(|_| AgentView::of(&session.props) == AgentView::Conversation) {
        load(inner, &session, &command, agent)?;
    }
    Ok(view_of(&inner.state(), &session, agent.map_or("", Agent::as_str), true))
}

fn agent_terminal_working(state: &State, session: &Session) -> bool {
    agent_sessions::view(state, session).terminals.iter().any(|t| t.role == Role::Agent && t.status.as_deref() == Some("working"))
}

fn switch(inner: &Arc<Inner>, input: ConversationViewIn) -> Result<ConversationView, RpcError> {
    let session = resolve(&inner.state(), &input.session)?;
    if session.state != SessionState::Active {
        return Err(RpcError::new(ErrorKind::Conflict, format!("session {} is not active; start it first", session.id)));
    }
    let command = agent_command(inner, &session)?;
    let Some(agent) = Agent::of(&session, &command) else {
        return Err(RpcError::new(ErrorKind::Invalid, format!("session {} runs {}, which has no conversation view yet", session.id, program(&command))).hint("claude and pi sessions and codex coding sessions have one so far"));
    };
    if AgentView::of(&session.props) == input.view {
        return show(inner, &session.id);
    }
    match input.view {
        AgentView::Conversation => to_conversation(inner, session, &command, agent, input.force),
        AgentView::Terminal => to_terminal(inner, session, &command, agent, input.force),
    }?;
    show(inner, &input.session)
}

fn created(session: &Session) -> std::time::SystemTime {
    std::time::UNIX_EPOCH + std::time::Duration::from_nanos(u64::try_from(session.created_at.0).unwrap_or(0))
}

fn to_conversation(inner: &Arc<Inner>, session: Session, command: &str, agent: Agent, force: bool) -> Result<(), RpcError> {
    if !force && agent_terminal_working(&inner.state(), &session) {
        return Err(RpcError::new(ErrorKind::Conflict, format!("the agent of session {} is working", session.id)).hint("wait for its turn to end, or pass force to cut it off"));
    }
    let known = session.agent_session_id.clone().filter(|id| agent != Agent::Codex || has_transcript(inner, &session, agent, id));
    let id = known.or_else(|| match agent {
        Agent::Claude => claude_config_dir(inner).and_then(|config| claude::newest_conversation(&config, &session.path, created(&session))),
        Agent::Codex => codex_home(inner).and_then(|home| codex::newest_thread(&home, &session.path, created(&session))),
        Agent::Pi => pi_sessions_dir(inner).and_then(|dir| pi::newest_session(&dir, &session.path, created(&session))),
    });
    // The record changes first: the agent terminal's end must not stop a chat whose agent moved to the conversation view.
    update_record(inner, &session.id, None, |s| {
        s.props.insert(VIEW_PROP.to_owned(), Value::String(AgentView::Conversation.as_str().to_owned()));
        if id.is_some() {
            s.agent_session_id = id.clone();
        }
    })?;
    let session = resolve(&inner.state(), &session.id)?;
    for terminal in agent_sessions::live_terminals(inner, &session).iter().filter(|t| t.labels.get(sessions::view::ROLE_LABEL).is_some_and(|r| r == Role::Agent.as_str())) {
        if let Err(e) = inner.terminals.kill(&terminal.address)
            && e.kind() != ErrorKind::NotFound
        {
            tracing::warn!(terminal = %terminal.address, "cannot close the agent terminal for the conversation view: {}", e.message);
        }
    }
    let mut state = inner.state();
    let conversation = entry(&mut state, &session.id, agent);
    conversation.loaded = false;
    conversation.error = None;
    conversation.status = ConversationStatus::Stopped;
    drop(state);
    load(inner, &session, command, agent)?;
    let mut state = inner.state();
    publish_changed(&mut state, &session);
    Ok(())
}

fn to_terminal(inner: &Arc<Inner>, session: Session, command: &str, agent: Agent, force: bool) -> Result<(), RpcError> {
    {
        let mut state = inner.state();
        let conversation = entry(&mut state, &session.id, agent);
        if !force && matches!(conversation.status, ConversationStatus::Working | ConversationStatus::Blocked | ConversationStatus::Starting) {
            return Err(RpcError::new(ErrorKind::Conflict, format!("the agent of session {} is working", session.id)).hint("wait for its turn to end, interrupt it, or pass force"));
        }
        let process = conversation.process.take();
        conversation.driver = None;
        conversation.status = ConversationStatus::Stopped;
        conversation.asking.clear();
        drop(state);
        stop_process(process);
    }
    update_record(inner, &session.id, None, |s| drop(s.props.remove(VIEW_PROP)))?;
    // The stored record, not the published view: the view qualifies `workspace` with its machine, and a chat's command lookup takes the bare key.
    let session = resolve(&inner.state(), &session.id)?;
    let line = match (&session.agent_session_id, session.kind) {
        (Some(id), Kind::Code) if has_transcript(inner, &session, agent, id) => match agent {
            Agent::Claude => claude::terminal_line(command, id),
            Agent::Codex => codex::terminal_line(command, id),
            Agent::Pi => pi::terminal_line(command, id),
        },
        (Some(id), Kind::Chat) => match crate::chats::agent_line(inner, &session, id, true)? {
            (line, true) => line,
            (line, false) if agent == Agent::Pi => pi::terminal_line(&line, id),
            (line, false) => claude::terminal_line(&line, id),
        },
        _ => command.to_owned(),
    };
    let argv = match session.kind {
        Kind::Code => agent_sessions::agent_argv(&agent_sessions::login_shell(), &line, None),
        Kind::Chat => agent_sessions::command_argv(&agent_sessions::login_shell(), &line),
    };
    let spec = run_spec(&inner.machines.machine_id, &session, None, &agent_name(command), Role::Agent, argv);
    inner.terminals.run(&spec)?;
    let terminals = agent_sessions::live_terminals(inner, &session);
    let mut state = inner.state();
    state.live.terminals.insert(session.id.clone(), terminals);
    publish_changed(&mut state, &session);
    Ok(())
}

/// Whether the agent keeps conversation `id` on disk, so a new process can resume it.
fn has_transcript(inner: &Inner, session: &Session, agent: Agent, id: &str) -> bool {
    match agent {
        Agent::Claude => claude_config_dir(inner).is_none_or(|config| claude::transcript_file(&config, &session.path, id).is_some()),
        Agent::Codex => codex_home(inner).is_some_and(|home| codex::has_thread(&home, id)),
        Agent::Pi => pi_sessions_dir(inner).is_none_or(|dir| pi::session_file(&dir, &session.path, id).is_some()),
    }
}

/// The session in the conversation view, refusing one that is not.
fn conversation_session(inner: &Arc<Inner>, reference: &str) -> Result<(Session, String, Agent), RpcError> {
    let session = resolve(&inner.state(), reference)?;
    if AgentView::of(&session.props) != AgentView::Conversation {
        return Err(RpcError::new(ErrorKind::Conflict, format!("session {} shows its agent in a terminal", session.id)).hint(format!("switch it first: ktrl conversation switch {} conversation", session.id)));
    }
    if session.state != SessionState::Active {
        return Err(RpcError::new(ErrorKind::Conflict, format!("session {} is not active; start it first", session.id)));
    }
    let command = agent_command(inner, &session)?;
    let agent = Agent::of(&session, &command).ok_or_else(|| RpcError::new(ErrorKind::Invalid, format!("session {} runs {}, which has no conversation view yet", session.id, program(&command))))?;
    Ok((session, command, agent))
}

fn send(inner: &Arc<Inner>, input: ConversationSendIn) -> Result<ConversationView, RpcError> {
    let (session, command, agent) = conversation_session(inner, &input.session)?;
    load(inner, &session, &command, agent)?;
    let stdin = ensure_process(inner, &session, &command, agent)?;
    let records = {
        let mut state = inner.state();
        let id = format!("local-{}", REQUESTS.fetch_add(1, Ordering::Relaxed));
        let conversation = entry(&mut state, &session.id, agent);
        let item = conversation.transcript.entry(&id, || Item { id: id.clone(), kind: ItemKind::User, text: input.text.clone(), tool: None, streaming: false }).clone();
        conversation.status = ConversationStatus::Working;
        conversation.error = None;
        let records = conversation.driver.as_mut().map(|d| d.send(&input.text)).unwrap_or_default();
        publish_item(&mut state, &session.id, &item);
        publish_changed(&mut state, &session);
        records
    };
    for record in &records {
        write_record(&stdin, record)?;
    }
    Ok(view_of(&inner.state(), &session, agent.as_str(), false))
}

/// Text for a session's agent, delivered to its conversation process when the session shows its agent in the
/// conversation view: that agent has no terminal to type into. None when the text should go to a terminal instead
/// (the terminal view, or `terminal` names a terminal other than the agent). The address it answers is the
/// session's, `conversation/<id>`, and the turn is the count of messages sent so far.
pub(crate) fn deliver(inner: &Arc<Inner>, reference: &str, terminal: Option<&str>, text: &str, options: &SendText) -> Result<Option<SentOut>, RpcError> {
    let Some(session) = agent_in_view(inner, reference, terminal)? else { return Ok(None) };
    let status = |state: &State| state.conversations.by_session.get(&session.id).map_or(ConversationStatus::Stopped, |c| c.status);
    let before = status(&inner.state());
    if before == ConversationStatus::Blocked && !options.force {
        return Err(RpcError::new(ErrorKind::Conflict, format!("the agent of session {} is waiting on an approval; nothing sent", session.id)).hint("answer it in the conversation view, or pass force"));
    }
    if let Some(wanted) = options.only_if.as_deref() {
        let word = before.session_status().unwrap_or("idle");
        if word != wanted {
            return Err(RpcError::new(ErrorKind::Conflict, format!("the agent of session {} is {word}, not {wanted}; nothing sent", session.id)));
        }
    }
    send(inner, ConversationSendIn { session: session.id.clone(), text: text.to_owned() })?;
    if options.wait {
        let deadline = Instant::now() + Duration::from_secs_f64(options.timeout.unwrap_or(DEFAULT_WAIT_S));
        while matches!(status(&inner.state()), ConversationStatus::Working | ConversationStatus::Starting) && Instant::now() < deadline {
            std::thread::sleep(WAIT_POLL);
        }
    }
    Ok(Some(sent_to(&inner.state(), &session)))
}

/// Keys for a session's agent in the conversation view. Only an interrupt (esc or ctrl+c) means anything there.
pub(crate) fn deliver_keys(inner: &Arc<Inner>, reference: &str, terminal: Option<&str>, keys: &[String]) -> Result<Option<SentOut>, RpcError> {
    let Some(session) = agent_in_view(inner, reference, terminal)? else { return Ok(None) };
    if !keys.iter().all(|k| matches!(k.as_str(), "esc" | "escape" | "ctrl+c")) {
        return Err(RpcError::new(ErrorKind::Invalid, format!("session {} shows its agent in the conversation view, which takes text, not keys", session.id)).hint("send text, or switch it back: ktrl conversation switch <session> terminal"));
    }
    interrupt(inner, &session.id)?;
    Ok(Some(sent_to(&inner.state(), &session)))
}

const DEFAULT_WAIT_S: f64 = 180.0;
const WAIT_POLL: Duration = Duration::from_millis(100);

fn agent_in_view(inner: &Arc<Inner>, reference: &str, terminal: Option<&str>) -> Result<Option<Session>, RpcError> {
    let session = resolve(&inner.state(), reference)?;
    if AgentView::of(&session.props) != AgentView::Conversation {
        return Ok(None);
    }
    let command = agent_command(inner, &session)?;
    if Agent::of(&session, &command).is_none() || terminal.is_some_and(|t| t != "agent" && t != agent_name(&command)) {
        return Ok(None);
    }
    Ok(Some(session))
}

fn sent_to(state: &State, session: &Session) -> SentOut {
    let conversation = state.conversations.by_session.get(&session.id);
    let turn = conversation.map_or(0, |c| c.transcript.items.iter().filter(|i| i.kind == ItemKind::User).count() as u64);
    let status = conversation.and_then(|c| c.status.session_status()).map(str::to_owned);
    SentOut { address: format!("conversation/{}", session.id), turn, status }
}

fn answer(inner: &Arc<Inner>, input: ConversationAnswerIn) -> Result<ConversationView, RpcError> {
    let (session, _, agent) = conversation_session(inner, &input.session)?;
    let (stdin, record) = {
        let mut state = inner.state();
        let conversation = entry(&mut state, &session.id, agent);
        let Some(held) = conversation.asking.remove(&input.request) else {
            return Err(RpcError::new(ErrorKind::NotFound, format!("no tool of session {} waits on request {}", session.id, input.request)));
        };
        let (Some(stdin), Some(driver)) = (conversation.process.as_ref().map(|p| Arc::clone(&p.stdin)), conversation.driver.as_ref()) else {
            return Err(RpcError::new(ErrorKind::Conflict, format!("the agent of session {} is not running", session.id)));
        };
        let record = driver.answer(&input.request, &held, input.allow, input.message.as_deref());
        let changed = conversation.transcript.items.iter_mut().find(|i| i.tool.as_ref().is_some_and(|t| t.request.as_deref() == Some(input.request.as_str()))).map(|item| {
            let tool = item.tool.as_mut().expect("found by its tool");
            tool.request = None;
            tool.status = if input.allow { ToolStatus::Running } else { ToolStatus::Denied };
            item.clone()
        });
        conversation.status = if conversation.asking.is_empty() { ConversationStatus::Working } else { ConversationStatus::Blocked };
        if let Some(item) = changed {
            publish_item(&mut state, &session.id, &item);
        }
        publish_changed(&mut state, &session);
        (stdin, record)
    };
    write_record(&stdin, &record)?;
    Ok(view_of(&inner.state(), &session, agent.as_str(), false))
}

fn interrupt(inner: &Arc<Inner>, reference: &str) -> Result<ConversationView, RpcError> {
    let (session, _, agent) = conversation_session(inner, reference)?;
    let pending = {
        let mut state = inner.state();
        let conversation = entry(&mut state, &session.id, agent);
        conversation.process.as_ref().map(|p| Arc::clone(&p.stdin)).zip(conversation.driver.as_mut().and_then(Driver::interrupt))
    };
    if let Some((stdin, record)) = pending {
        write_record(&stdin, &record)?;
    }
    Ok(view_of(&inner.state(), &session, agent.as_str(), false))
}

fn write_record(stdin: &Mutex<ChildStdin>, record: &Value) -> Result<(), RpcError> {
    let mut line = serde_json::to_vec(record).expect("a record is JSON");
    line.push(b'\n');
    let mut stdin = lock(stdin);
    stdin.write_all(&line).and_then(|()| stdin.flush()).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("the agent's process does not take input: {e}")))
}

/// The running process's stdin, starting the process when none runs.
fn ensure_process(inner: &Arc<Inner>, session: &Session, command: &str, agent: Agent) -> Result<Arc<Mutex<ChildStdin>>, RpcError> {
    if let Some(stdin) = inner.state().conversations.by_session.get(&session.id).and_then(|c| c.process.as_ref().map(|p| Arc::clone(&p.stdin))) {
        return Ok(stdin);
    }
    let (line, mut driver) = match agent {
        Agent::Claude => {
            let (id, resume) = match &session.agent_session_id {
                Some(id) => (id.clone(), has_transcript(inner, session, agent, id)),
                None => (sessions::new_uuid(), false),
            };
            if session.agent_session_id.as_deref() != Some(id.as_str()) {
                let id = id.clone();
                update_record(inner, &session.id, None, move |s| s.agent_session_id = Some(id))?;
            }
            let line = match session.kind {
                Kind::Code => claude::line(&agent_sessions::wired(inner, command), &id, resume),
                Kind::Chat => match crate::chats::agent_line(inner, session, &id, resume)? {
                    (line, true) => format!("{line} {}", claude::STRUCTURED_FLAGS),
                    (line, false) => claude::line(&line, &id, resume),
                },
            };
            (line, Driver::Claude(claude::Fold::default()))
        }
        Agent::Pi => {
            let id = session.agent_session_id.clone().unwrap_or_else(sessions::new_uuid);
            if session.agent_session_id.is_none() {
                let id = id.clone();
                update_record(inner, &session.id, None, move |s| s.agent_session_id = Some(id))?;
            }
            let line = match session.kind {
                Kind::Code => pi::line(&agent_sessions::wired(inner, command), &id),
                Kind::Chat => match crate::chats::agent_line(inner, session, &id, true)? {
                    (line, true) => format!("{line} {}", pi::STRUCTURED_FLAGS),
                    (line, false) => pi::line(&line, &id),
                },
            };
            (line, Driver::Pi(pi::Fold::default()))
        }
        Agent::Codex => {
            let resume = session.agent_session_id.clone().filter(|id| has_transcript(inner, session, agent, id));
            (codex::line(&agent_sessions::wired(inner, command)), Driver::Codex(codex::Fold::new(resume, &session.path, command)))
        }
    };
    let opening = match &mut driver {
        Driver::Codex(fold) => fold.start(),
        Driver::Claude(_) | Driver::Pi(_) => Vec::new(),
    };
    let argv = agent_sessions::command_argv(&agent_sessions::login_shell(), &line);
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]).current_dir(&session.path).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd.env("KTRLR_SESSION", format!("{}/{}", inner.machines.machine_id, session.id));
    let mut child = spawn::spawn(&mut cmd).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot start {}: {e}", program(command))))?;
    let stdin = Arc::new(Mutex::new(child.stdin.take().expect("stdin is piped")));
    let stdout = child.stdout.take().expect("stdout is piped");
    let stderr = child.stderr.take().expect("stderr is piped");
    let generation = GENERATION.fetch_add(1, Ordering::Relaxed);
    let child = Arc::new(Mutex::new(child));
    {
        let mut state = inner.state();
        let conversation = entry(&mut state, &session.id, agent);
        conversation.process = Some(Process { stdin: Arc::clone(&stdin), child: Arc::clone(&child), generation });
        conversation.driver = Some(driver);
        conversation.status = ConversationStatus::Starting;
        conversation.asking.clear();
    }
    for record in &opening {
        write_record(&stdin, record)?;
    }
    let tail = Arc::new(Mutex::new(String::new()));
    {
        let tail = Arc::clone(&tail);
        std::thread::Builder::new().name("conversation-stderr".into()).spawn(move || read_stderr(stderr, &tail)).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))?;
    }
    let reader = Arc::clone(inner);
    let session_id = session.id.clone();
    std::thread::Builder::new()
        .name("conversation".into())
        .spawn(move || read_stdout(&reader, &session_id, generation, stdout, &child, &tail))
        .map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))?;
    Ok(stdin)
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

fn read_stdout(inner: &Arc<Inner>, session_id: &str, generation: u64, stdout: impl Read, child: &Mutex<Child>, tail: &Mutex<String>) {
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        let Ok(record) = serde_json::from_str::<Value>(&line) else { continue };
        apply(inner, session_id, generation, &record);
    }
    let status = lock(child).wait();
    let mut state = inner.state();
    let Some(conversation) = state.conversations.by_session.get_mut(session_id).filter(|c| c.process.as_ref().is_some_and(|p| p.generation == generation)) else { return };
    conversation.process = None;
    conversation.driver = None;
    conversation.asking.clear();
    let failed = status.map_or(true, |s| !s.success());
    let was = conversation.status;
    conversation.status = ConversationStatus::Stopped;
    if failed && was != ConversationStatus::Idle {
        let tail = lock(tail).trim().to_owned();
        conversation.error = Some(if tail.is_empty() { "the agent's process ended".to_owned() } else { tail });
    }
    if let Ok(session) = state.sessions.get(session_id) {
        publish_changed(&mut state, &session);
    }
}

fn apply(inner: &Arc<Inner>, session_id: &str, generation: u64, record: &Value) {
    let mut state = inner.state();
    let Some(conversation) = state.conversations.by_session.get_mut(session_id).filter(|c| c.process.as_ref().is_some_and(|p| p.generation == generation)) else { return };
    let Some(driver) = conversation.driver.as_mut() else { return };
    let (changed, signal, replies) = driver.apply(&mut conversation.transcript, record);
    let codex = matches!(driver, Driver::Codex(_));
    let mut status_moved = false;
    let mut adopted = None;
    match signal {
        Signal::TurnDone { error } => {
            for item in conversation.transcript.items.iter_mut().filter(|i| i.streaming) {
                item.streaming = false;
            }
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
        // codex is ready once it names its thread; claude starts its turn with its first record.
        Signal::SessionId(id) if codex => {
            if conversation.status == ConversationStatus::Starting {
                conversation.status = ConversationStatus::Idle;
                status_moved = true;
            }
            adopted = Some(id);
        }
        Signal::SessionId(_) | Signal::None => {
            if !codex && conversation.status == ConversationStatus::Starting {
                conversation.status = ConversationStatus::Working;
                status_moved = true;
            }
        }
    }
    let stdin = (!replies.is_empty()).then(|| conversation.process.as_ref().map(|p| Arc::clone(&p.stdin))).flatten();
    let now = Instant::now();
    let due: Vec<Item> = changed
        .iter()
        .filter_map(|id| conversation.transcript.get(id))
        .filter(|item| !item.streaming || conversation.sent_at.get(&item.id).is_none_or(|at| now.duration_since(*at) >= STREAM_PUBLISH))
        .cloned()
        .collect();
    for item in &due {
        conversation.sent_at.insert(item.id.clone(), now);
    }
    for item in &due {
        publish_item(&mut state, session_id, item);
    }
    if status_moved && let Ok(session) = state.sessions.get(session_id) {
        publish_changed(&mut state, &session);
    }
    let stale = adopted.filter(|id| state.sessions.get(session_id).is_ok_and(|s| s.agent_session_id.as_deref() != Some(id.as_str())));
    drop(state);
    if let Some(stdin) = stdin {
        for reply in &replies {
            if let Err(e) = write_record(&stdin, reply) {
                tracing::warn!(session = session_id, "cannot answer the agent: {}", e.message);
            }
        }
    }
    if let Some(id) = stale
        && let Err(e) = update_record(inner, session_id, None, move |s| s.agent_session_id = Some(id))
    {
        tracing::warn!(session = session_id, "cannot keep the agent's conversation id: {}", e.message);
    }
}

fn stop_process(process: Option<Process>) {
    let Some(process) = process else { return };
    // Closing stdin asks claude to finish; the kill covers a process that does not.
    drop(process.stdin);
    let child = process.child;
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(2));
        let mut child = lock(&child);
        if matches!(child.try_wait(), Ok(None)) {
            let _ = child.kill();
        }
    });
}

/// Stops a session's conversation process and forgets its items, when the session stops or goes.
pub(crate) fn forget(inner: &Inner, session: &str) {
    inner.state().conversations.forget(session);
}

pub fn conversation_handlers(router: &mut Router) {
    router.bind_free::<ConversationShow>(|inner, _, input| show(inner, &input.session));
    router.bind_free::<ConversationSwitch>(|inner, _, input| switch(inner, input));
    router.bind_free::<ConversationSend>(|inner, _, input| send(inner, input));
    router.bind_free::<ConversationAnswer>(|inner, _, input| answer(inner, input));
    router.bind_free::<ConversationInterrupt>(|inner, _, input| interrupt(inner, &input.session));
}
