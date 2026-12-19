//! Session sharing, guest side: this machine joins a conversation another machine hosts. A joined share pairs through the code
//! server, dials the host's endpoint and reads the conversation the host sends. It lives in memory only, so a restart forgets it.
//!
//! The network work runs on the share runtime and reports through the same channel as the host side; the daemon thread that reads
//! it (`apply`) changes the joined share under the state lock and publishes events. A guest only reads: it sends the hello and a
//! leave, and nothing it could send reaches the host's agent.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::time::Duration;

use ::share::wire::{EndReason, GuestMsg, HostMsg, PROTOCOL_VERSION, Row, RowKind, RowToolStatus};
use ::share::{Code, EndpointConfig, Link, LinkError, MailboxError, PairError, PeerAddr, ShareEndpoint, Task, WsMailbox, pairing};
use ktrlr_ops::agent::conversation::{EventKind, HarnessEvent, Item, ItemKind, ToolCall, ToolKind, ToolStatus};
use ktrlr_ops::agent::share::{JoinedEndReason, JoinedEnded, JoinedPath, JoinedRef, JoinedState, JoinedView, ShareJoinIn};
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use super::gateway::{Allowlist, Guard, Report, Reports};
use super::ops::{endpoint_config, own_id};
use super::{Engine, ShareClock, Shares};
use crate::{Inner, State, lock};

/// Rows a joined share holds. A host that sends more makes the oldest go, so a hostile host cannot grow this daemon's memory
/// without bound. A busy conversation of several hours stays well under it.
pub(super) const MAX_ROWS: usize = 5_000;

/// What the held rows may weigh together (text, tool input and output, ids), in bytes. Also the most one `share.joined` answer carries.
pub(super) const MAX_BYTES: usize = 32 * 1024 * 1024;

/// Joined shares that are not over, per machine. Each holds a link to a host.
pub(super) const MAX_ACTIVE: usize = 8;

/// Ended and failed joined shares that stay until the person closes them; the oldest go first.
const KEPT_OVER: usize = 20;

/// How long `share.leave` waits for the task to say goodbye and for the host to close: the frame, then the link's close.
const LEAVE_WAIT: Duration = Duration::from_secs(10);

/// How long binding the endpoint may take.
const BIND_WAIT: Duration = Duration::from_secs(30);

/// The longest a name the host sent (its user, its agent) is shown.
const MAX_SHOWN_CHARS: usize = 128;

const WRONG_CODE: &str = "That code didn't work, and it is now off. Ask for a new one.";

/// The waits and the redial schedule of a guest. Tests shorten them.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GuestTiming {
    /// How long pairing with the host may take once the code server is open.
    pub pair_wait: Duration,
    pub dial_wait: Duration,
    /// How long one frame to the host may take to send.
    pub send_wait: Duration,
    /// How long, after pairing, a guest the host turns away at the door keeps dialing (the host lets the guest's endpoint in a moment
    /// after pairing, and can be a moment behind), on the share clock.
    pub connect_window_ms: u64,
    pub redial_first: Duration,
    pub redial_cap: Duration,
    /// How long a lost link is tried again before the share ends as unreachable, on the share clock.
    pub offline_grace_ms: u64,
    /// How long the guest waits for the host to close after it said it leaves.
    pub leave_linger: Duration,
    pub path_every: Duration,
}

impl Default for GuestTiming {
    fn default() -> Self {
        GuestTiming {
            pair_wait: Duration::from_secs(60),
            dial_wait: Duration::from_secs(15),
            send_wait: Duration::from_secs(5),
            connect_window_ms: 30_000,
            redial_first: Duration::from_millis(250),
            redial_cap: Duration::from_secs(5),
            offline_grace_ms: 2 * 60 * 1000,
            leave_linger: Duration::from_secs(3),
            path_every: Duration::from_secs(5),
        }
    }
}

/// What the daemon says to the task of a joined share.
pub(super) enum Command {
    /// Say goodbye to the host and end. Signals once the link is closed.
    Leave(SyncSender<()>),
}

/// What a task reports about its joined share.
#[derive(Debug)]
pub(crate) enum Event {
    Paired {
        words: [String; 2],
    },
    Welcomed {
        host: String,
        agent: String,
        ends_at: Option<u64>,
        you: u8,
    },
    Snapshot {
        rows: Vec<Row>,
        working: bool,
    },
    Row(Box<Row>),
    Working(bool),
    Path(JoinedPath),
    /// The link dropped and is tried again.
    Offline {
        error: String,
    },
    /// A frame came again after `Offline`.
    Back,
    Ended(JoinedEndReason),
    Failed(String),
}

fn ended_reason(reason: EndReason) -> JoinedEndReason {
    match reason {
        EndReason::Stopped => JoinedEndReason::Stopped,
        EndReason::Expired => JoinedEndReason::Expired,
        EndReason::ConversationClosed => JoinedEndReason::ConversationClosed,
        EndReason::SharingOff => JoinedEndReason::SharingOff,
        EndReason::HostShutdown => JoinedEndReason::HostShutdown,
        EndReason::HostUnreachable => JoinedEndReason::HostUnreachable,
        EndReason::Removed => JoinedEndReason::Removed,
        EndReason::Other => JoinedEndReason::Other,
    }
}

/// A word of an enum as serde names it (`shell`, `task`), or none for one this build does not know.
fn word<T: DeserializeOwned>(text: &str) -> Option<T> {
    serde_json::from_value(Value::String(text.to_owned())).ok()
}

/// A wire row as the conversation item the app already draws. Only what the wire carries: no times, images, paths, requests or todo
/// lists. A kind or status this build does not know shows as a notice or a lost call, whose text still reads.
pub(super) fn item_of(row: Row) -> Item {
    let kind = match row.kind {
        RowKind::User => ItemKind::User,
        RowKind::Assistant => ItemKind::Assistant,
        RowKind::Thinking => ItemKind::Thinking,
        RowKind::Tool => ItemKind::Tool,
        RowKind::Notice | RowKind::Other => ItemKind::Notice,
        RowKind::Event => ItemKind::Event,
    };
    let tool = row.tool.map(|tool| ToolCall {
        name: tool.name,
        input: tool.input,
        output: tool.output,
        status: match tool.status {
            RowToolStatus::Running => ToolStatus::Running,
            RowToolStatus::Asking => ToolStatus::Asking,
            RowToolStatus::Done => ToolStatus::Done,
            RowToolStatus::Failed => ToolStatus::Failed,
            RowToolStatus::Denied => ToolStatus::Denied,
            RowToolStatus::Lost | RowToolStatus::Other => ToolStatus::Lost,
        },
        request: None,
        kind: tool.kind.as_deref().and_then(word::<ToolKind>),
        todos: Vec::new(),
        tokens: None,
        background: None,
    });
    let event = row.event.map(|event| HarnessEvent { kind: word::<EventKind>(&event.kind).unwrap_or(EventKind::Message), summary: event.summary, failed: event.failed });
    Item { id: row.id, kind, text: row.text, tool, event, images: Vec::new(), streaming: row.streaming, started_at: None, ended_at: None, parent: row.parent, not_sent: None }
}

fn weight(item: &Item) -> usize {
    let tool = item.tool.as_ref().map_or(0, |tool| tool.name.len() + tool.output.len() + tool.input.to_string().len());
    let event = item.event.as_ref().map_or(0, |event| event.summary.len());
    128 + item.id.len() + item.text.len() + item.parent.as_ref().map_or(0, String::len) + tool + event
}

struct Held {
    item: Item,
    weight: usize,
}

/// The rows of one joined share, oldest first, capped by count and by weight.
#[derive(Default)]
pub(super) struct Transcript {
    rows: VecDeque<Held>,
    bytes: usize,
}

impl Transcript {
    fn replace(&mut self, rows: Vec<Row>) {
        self.rows.clear();
        self.bytes = 0;
        for row in rows {
            self.push(item_of(row));
        }
    }

    fn push(&mut self, item: Item) {
        let weight = weight(&item);
        self.bytes += weight;
        self.rows.push_back(Held { item, weight });
        self.evict();
    }

    /// A row with a known id replaces that row where it stands; a new one goes last. Answers the item as it is held.
    fn upsert(&mut self, row: Row) -> Item {
        let item = item_of(row);
        match self.rows.iter().rposition(|held| held.item.id == item.id) {
            Some(at) => {
                let weight = weight(&item);
                self.bytes = self.bytes - self.rows[at].weight + weight;
                self.rows[at] = Held { item: item.clone(), weight };
                self.evict();
            }
            None => self.push(item.clone()),
        }
        item
    }

    /// The oldest rows go until the rest fit. The newest row always stays, whatever it weighs.
    fn evict(&mut self) {
        while self.rows.len() > MAX_ROWS || (self.bytes > MAX_BYTES && self.rows.len() > 1) {
            if let Some(old) = self.rows.pop_front() {
                self.bytes -= old.weight;
            }
        }
    }

    pub(super) fn items(&self) -> Vec<Item> {
        self.rows.iter().map(|held| held.item.clone()).collect()
    }
}

pub(super) struct Joined {
    pub(super) id: String,
    name: String,
    state: JoinedState,
    words: Option<[String; 2]>,
    host: Option<String>,
    agent: Option<String>,
    you: Option<u8>,
    ends_at: Option<u64>,
    working: bool,
    path: Option<JoinedPath>,
    revision: u64,
    error: Option<String>,
    ended: Option<JoinedEnded>,
    created_at: u64,
    welcomed: bool,
    transcript: Transcript,
    task: Option<Task>,
    commands: mpsc::UnboundedSender<Command>,
}

/// What an event did to a joined share.
#[derive(Debug, PartialEq)]
pub(super) enum Applied {
    Ignored,
    Changed,
    Row(Box<Item>),
}

fn shown(text: String) -> String {
    text.chars().take(MAX_SHOWN_CHARS).collect()
}

impl Joined {
    pub(super) fn new(id: String, name: String, created_at: u64, task: Option<Task>, commands: mpsc::UnboundedSender<Command>) -> Joined {
        Joined {
            id,
            name,
            state: JoinedState::Pairing,
            words: None,
            host: None,
            agent: None,
            you: None,
            ends_at: None,
            working: false,
            path: None,
            revision: 0,
            error: None,
            ended: None,
            created_at,
            welcomed: false,
            transcript: Transcript::default(),
            task,
            commands,
        }
    }

    pub(super) fn is_over(&self) -> bool {
        matches!(self.state, JoinedState::Ended | JoinedState::Failed)
    }

    pub(super) fn view(&self, with_rows: bool) -> JoinedView {
        JoinedView {
            id: self.id.clone(),
            machine: sessions::LOCAL_MACHINE.to_owned(),
            state: self.state,
            name: self.name.clone(),
            words: self.words.clone(),
            host: self.host.clone(),
            agent: self.agent.clone(),
            you: self.you,
            ends_at: self.ends_at,
            working: self.working,
            path: self.path,
            revision: self.revision,
            error: self.error.clone(),
            ended: self.ended.clone(),
            created_at: self.created_at,
            rows: if with_rows { self.transcript.items() } else { Vec::new() },
        }
    }

    /// Applies what the task reported. A joined share that is over takes nothing more; rows, status and a snapshot count only once the
    /// host has welcomed this guest, so a host that sends them first changes nothing.
    pub(super) fn apply(&mut self, event: Event, now: u64) -> Applied {
        if self.is_over() {
            return Applied::Ignored;
        }
        match event {
            Event::Paired { words } => {
                self.words = Some(words);
                self.state = JoinedState::Waiting;
            }
            Event::Welcomed { host, agent, ends_at, you } => {
                self.host = Some(shown(host));
                self.agent = Some(shown(agent));
                self.ends_at = ends_at;
                self.you = Some(you);
                self.welcomed = true;
                self.state = JoinedState::Live;
                self.error = None;
            }
            Event::Snapshot { rows, working } => {
                if !self.welcomed {
                    return Applied::Ignored;
                }
                self.transcript.replace(rows);
                self.working = working;
                self.revision += 1;
            }
            Event::Row(row) => {
                if !self.welcomed {
                    return Applied::Ignored;
                }
                return Applied::Row(Box::new(self.transcript.upsert(*row)));
            }
            Event::Working(working) => {
                if !self.welcomed || self.working == working {
                    return Applied::Ignored;
                }
                self.working = working;
            }
            Event::Path(path) => {
                if self.path == Some(path) {
                    return Applied::Ignored;
                }
                self.path = Some(path);
            }
            Event::Offline { error } => {
                self.state = JoinedState::Offline;
                self.error = Some(error);
            }
            Event::Back => {
                self.state = if self.welcomed { JoinedState::Live } else { JoinedState::Waiting };
                self.error = None;
            }
            Event::Ended(reason) => {
                self.state = JoinedState::Ended;
                self.ended = Some(JoinedEnded { reason, at: now });
                if reason != JoinedEndReason::HostUnreachable {
                    self.error = None;
                }
                self.finish();
            }
            Event::Failed(error) => {
                self.state = JoinedState::Failed;
                self.error = Some(error);
                self.finish();
            }
        }
        Applied::Changed
    }

    fn finish(&mut self) {
        self.path = None;
        self.working = false;
        self.task = None;
    }

    /// Stops the task, if one runs. Only for a joined share the daemon ends by itself.
    pub(super) fn abort(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl Shares {
    /// Every joined share, newest first, with no rows.
    pub(super) fn joined_views(&self) -> Vec<JoinedView> {
        let mut all: Vec<&Joined> = self.joined.values().collect();
        all.sort_by(|a, b| (b.created_at, &b.id).cmp(&(a.created_at, &a.id)));
        all.into_iter().map(|joined| joined.view(false)).collect()
    }

    pub(super) fn joined_view(&self, id: &str, with_rows: bool) -> Option<JoinedView> {
        self.joined.get(id).map(|joined| joined.view(with_rows))
    }

    /// Joined shares that are not over: the ones that need the engine.
    pub(super) fn active_joined(&self) -> usize {
        self.joined.values().filter(|joined| !joined.is_over()).count()
    }

    fn prune_joined(&mut self) {
        let mut over: Vec<(u64, String)> = self.joined.values().filter(|j| j.is_over()).map(|j| (j.ended.as_ref().map_or(j.created_at, |e| e.at), j.id.clone())).collect();
        if over.len() <= KEPT_OVER {
            return;
        }
        over.sort();
        for (_, id) in over.drain(..over.len() - KEPT_OVER) {
            self.joined.remove(&id);
        }
    }

    /// The daemon stops: the tasks end and the joined shares stay as they were.
    pub(super) fn abort_joined(&mut self) {
        self.joined.values_mut().for_each(Joined::abort);
    }
}

fn publish_changed(state: &mut State, id: &str) {
    if let Some(view) = state.shares.joined_view(id, false) {
        state.hub.publish(Topic::Shares, "share.joined.changed", json!({ "machine": sessions::LOCAL_MACHINE, "joined": view }));
    }
}

/// Applies a task's report under the state lock and tells the viewers.
pub(super) fn apply(state: &mut State, id: &str, event: Event) {
    let now = state.shares.now();
    let Some(joined) = state.shares.joined.get_mut(id) else { return };
    let was_over = joined.is_over();
    match joined.apply(event, now) {
        Applied::Ignored => {}
        Applied::Changed => publish_changed(state, id),
        Applied::Row(row) => state.hub.publish(Topic::Shares, "share.row", json!({ "machine": sessions::LOCAL_MACHINE, "joined": id, "row": row })),
    }
    let over = state.shares.joined.get(id).is_some_and(Joined::is_over);
    if over && !was_over {
        state.shares.prune_joined();
        if let Some(reports) = &state.shares.reports {
            let _ = reports.try_send(Report::Check);
        }
    }
}

fn invalid(message: impl Into<String>) -> RpcError {
    RpcError::new(ErrorKind::Invalid, message)
}

fn not_found(id: &str) -> RpcError {
    RpcError::new(ErrorKind::NotFound, format!("no joined share {id}")).hint("ktrl share list shows them; a daemon restart forgets every joined share")
}

/// `share.join`: answers at once with the share in state pairing. The pairing and the link run on the share runtime.
pub(super) fn join(inner: &Arc<Inner>, input: ShareJoinIn) -> Result<JoinedView, RpcError> {
    let settings = lock(&inner.config).share.clone();
    let code = Code::parse(&input.code).map_err(|e| invalid(format!("{e}")).hint("copy the code the host gave you, or its ktrlr://join link"))?;
    let name = input.name.unwrap_or_else(|| settings.name.clone());
    let name =
        ::share::wire::clean_name(&name).ok_or_else(|| invalid("give the name the host will see: ktrl share join <code> --name <name>").hint("or set a default: ktrl share settings --name <name>"))?;
    let config = endpoint_config(inner, &settings)?;

    let mut state = inner.state();
    if state.shares.active_joined() >= MAX_ACTIVE {
        return Err(RpcError::new(ErrorKind::Conflict, format!("{MAX_ACTIVE} joined shares are already open")).hint("leave one with 'ktrl share leave <joined>', then try again"));
    }
    let (engine, _creating) = state.shares.engine_for_create()?;
    let guard = engine.guard_for_task().ok_or_else(|| RpcError::new(ErrorKind::Unavailable, "sharing is closing"))?;
    let id = ktrlr_kernel::random_id("sj-");
    let (commands_tx, commands) = mpsc::unbounded_channel();
    let session = Session { joined: id.clone(), reports: engine.reports.clone(), clock: state.shares.clock(), timing: engine.guest_timing, commands, _guard: guard };
    let task = engine.runtime.spawn(run(Run { session, engine: engine.clone(), code, name: name.clone(), code_server: settings.code_server, config }));
    let created_at = state.shares.now();
    state.shares.joined.insert(id.clone(), Joined::new(id.clone(), name, created_at, Some(task), commands_tx));
    publish_changed(&mut state, &id);
    state.shares.joined_view(&id, false).ok_or_else(|| not_found(&id))
}

/// `share.leave`: a joined share that is over is forgotten; one that is not says goodbye to the host first.
pub(super) fn leave(inner: &Arc<Inner>, input: JoinedRef) -> Result<JoinedView, RpcError> {
    let id = own_id(&input.joined).to_owned();
    let done = {
        let mut state = inner.state();
        let Some(joined) = state.shares.joined.get_mut(&id) else { return Err(not_found(&id)) };
        if joined.is_over() {
            let view = joined.view(false);
            state.shares.joined.remove(&id);
            return Ok(view);
        }
        let (done, waiting) = sync_channel(1);
        let has_link = joined.state != JoinedState::Pairing && joined.commands.send(Command::Leave(done)).is_ok();
        if !has_link {
            end_here(&mut state, &id);
            return state.shares.joined_view(&id, false).ok_or_else(|| not_found(&id));
        }
        waiting
    };
    // The task answers once the host closed the link; a host that does not is not waited on for ever.
    let _ = done.recv_timeout(LEAVE_WAIT);
    let mut state = inner.state();
    end_here(&mut state, &id);
    state.shares.joined_view(&id, false).ok_or_else(|| not_found(&id))
}

/// Ends a joined share as left from the daemon's side, if it is not over already.
fn end_here(state: &mut State, id: &str) {
    if let Some(joined) = state.shares.joined.get_mut(id)
        && !joined.is_over()
    {
        joined.abort();
        apply(state, id, Event::Ended(JoinedEndReason::Left));
    }
}

/// What a joined share's task holds apart from the engine.
struct Session {
    joined: String,
    reports: Reports,
    clock: ShareClock,
    timing: GuestTiming,
    commands: mpsc::UnboundedReceiver<Command>,
    _guard: Guard,
}

impl Session {
    fn now(&self) -> u64 {
        (self.clock)()
    }

    /// Hands an event to the daemon thread, in order. A full channel makes the task wait, which slows the host's frames down to what
    /// the daemon applies; nothing queues without bound and no runtime thread blocks.
    async fn emit(&self, event: Event) {
        let mut report = Report::Guest { joined: self.joined.clone(), event };
        loop {
            match self.reports.try_send(report) {
                Ok(()) | Err(TrySendError::Disconnected(_)) => return,
                Err(TrySendError::Full(back)) => {
                    report = back;
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
        }
    }
}

struct Run {
    session: Session,
    engine: Arc<Engine>,
    code: Code,
    name: String,
    code_server: String,
    config: EndpointConfig,
}

/// Counts one place on the endpoint's allow list for the host, and gives it back when the task ends or is stopped.
struct Allowance {
    allowlist: Arc<Allowlist>,
    id: ::share::EndpointId,
}

impl Allowance {
    fn new(allowlist: Arc<Allowlist>, id: ::share::EndpointId) -> Allowance {
        allowlist.allow(id);
        Allowance { allowlist, id }
    }
}

impl Drop for Allowance {
    fn drop(&mut self) {
        self.allowlist.forget(self.id);
    }
}

async fn run(run: Run) {
    let Run { mut session, engine, code, name, code_server, config } = run;
    let paired = match pair(&session, &engine, &config, &code, &name, &code_server).await {
        Ok(paired) => paired,
        Err(failed) => {
            session.emit(failed).await;
            return;
        }
    };
    // The host lets this guest's endpoint in as soon as it paired, and the guest lets the host's in the same way: an endpoint takes
    // connections from the ids it was told of, in both directions.
    let _allowance = Allowance::new(paired.allowlist, paired.host.id());
    session.emit(Event::Paired { words: paired.words }).await;
    let end = serve(&mut session, &paired.endpoint, &paired.host).await;
    session.emit(end).await;
}

struct Paired {
    endpoint: Arc<ShareEndpoint>,
    allowlist: Arc<Allowlist>,
    host: PeerAddr,
    words: [String; 2],
}

fn mailbox_failure(error: &MailboxError) -> String {
    match error {
        MailboxError::Unknown | MailboxError::Expired => "That code doesn't exist or has run out. Ask for a new one.".to_owned(),
        MailboxError::Crowded => "Someone already used that code. Ask for a new one.".to_owned(),
        MailboxError::Closed => WRONG_CODE.to_owned(),
        MailboxError::RateLimited => "The code server is busy with too many tries. Wait a minute and try again.".to_owned(),
        MailboxError::Unreachable(why) => format!("Couldn't reach the code server ({why}). Check your connection and share.code_server."),
    }
}

fn pair_failure(error: &PairError) -> String {
    match error {
        PairError::WrongCode => WRONG_CODE.to_owned(),
        PairError::Mailbox(error) => mailbox_failure(error),
        PairError::Protocol => "The pairing broke off. Ask for a new code.".to_owned(),
        PairError::Name => "That name can't be used. Pick another one.".to_owned(),
        PairError::Timeout => "The host did not answer in time. Ask for a new code.".to_owned(),
    }
}

async fn pair(session: &Session, engine: &Engine, config: &EndpointConfig, code: &Code, name: &str, code_server: &str) -> Result<Paired, Event> {
    let failed = |text: String| Event::Failed(text);
    let (endpoint, allowlist) = match timeout(BIND_WAIT, engine.endpoint(config)).await {
        Ok(Ok(open)) => open,
        Ok(Err(e)) => return Err(failed(format!("Couldn't open the sharing endpoint: {e}"))),
        Err(_) => return Err(failed("Couldn't open the sharing endpoint in time.".to_owned())),
    };
    let channel = {
        use ::share::Mailbox;
        WsMailbox::new(code_server).open(code.nameplate).await.map_err(|e| failed(mailbox_failure(&e)))?
    };
    let me = endpoint.addr().await.map_err(|e| failed(format!("Couldn't find an address to share: {e}")))?;
    let paired = pairing::guest(channel, code, &me, name, session.timing.pair_wait).await.map_err(|e| failed(pair_failure(&e)))?;
    Ok(Paired { endpoint, allowlist, host: paired.peer, words: paired.check_words })
}

/// What the link's last stretch came to.
enum Over {
    /// The share is over, or can go no further.
    Event(Event),
    /// The link dropped, or was closed at the door.
    Lost,
}

/// Where a guest stands while it keeps a link to the host.
struct Progress {
    paired_at: u64,
    /// Whether the host ever answered on a link: a link it turns away at the door never does.
    heard: bool,
    lost_at: Option<u64>,
    offline_shown: bool,
    backoff: Duration,
    path: Option<JoinedPath>,
    welcomed: bool,
}

fn leaving(command: Option<Command>) -> Event {
    if let Some(Command::Leave(done)) = command {
        let _ = done.try_send(());
    }
    Event::Ended(JoinedEndReason::Left)
}

async fn dial(endpoint: &ShareEndpoint, host: &PeerAddr, wait: Duration) -> Option<Link> {
    timeout(wait, endpoint.dial(host)).await.ok()?.ok()
}

/// Keeps a link to the host until the share is over. A link that drops is dialed again with a growing wait; the host may refuse the
/// first dials, for the allow list of its endpoint can be a moment behind its pairing.
async fn serve(session: &mut Session, endpoint: &ShareEndpoint, host: &PeerAddr) -> Event {
    let timing = session.timing;
    let mut progress = Progress { paired_at: session.now(), heard: false, lost_at: None, offline_shown: false, backoff: timing.redial_first, path: None, welcomed: false };
    loop {
        let dialed = tokio::select! {
            biased;
            command = session.commands.recv() => return leaving(command),
            link = dial(endpoint, host, timing.dial_wait) => link,
        };
        if let Some(link) = dialed {
            match over(session, link, &mut progress).await {
                Over::Event(event) => return event,
                Over::Lost => {}
            }
        }
        let now = session.now();
        if progress.heard {
            let since = *progress.lost_at.get_or_insert(now);
            if now >= since + timing.offline_grace_ms {
                return Event::Ended(JoinedEndReason::HostUnreachable);
            }
            if !progress.offline_shown {
                progress.offline_shown = true;
                session.emit(Event::Offline { error: "Lost the connection to the host. Trying again.".to_owned() }).await;
            }
        } else if now >= progress.paired_at + timing.connect_window_ms {
            return Event::Failed("Couldn't connect to the host. The share may have ended. Ask for a new code.".to_owned());
        }
        tokio::select! {
            biased;
            command = session.commands.recv() => return leaving(command),
            () = tokio::time::sleep(progress.backoff) => {}
        }
        progress.backoff = (progress.backoff * 2).min(timing.redial_cap);
    }
}

/// Ends the reader task with the link, whichever way `over` returns.
struct Reader(JoinHandle<()>);

impl Drop for Reader {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn path_differs(old: Option<JoinedPath>, new: Option<JoinedPath>) -> bool {
    match (old, new) {
        (_, None) => false,
        (None, Some(_)) => true,
        (Some(old), Some(new)) => old.direct != new.direct || old.rtt_ms.abs_diff(new.rtt_ms) > (old.rtt_ms / 4).max(25),
    }
}

fn unreadable() -> Event {
    Event::Failed("The host sent something this version of ktrlr can't read.".to_owned())
}

/// One link: the hello, then the host's frames until it closes or the share ends. The frames are read on a task of their own, since
/// a read cut off by another branch would lose the bytes it had taken.
async fn over(session: &mut Session, link: Link, progress: &mut Progress) -> Over {
    let timing = session.timing;
    let (handle, mut writer, mut reader) = link.split();
    let sent = timeout(timing.send_wait, writer.send(&GuestMsg::Hello { version: PROTOCOL_VERSION })).await;
    if !matches!(sent, Ok(Ok(()))) {
        handle.close("no hello");
        return Over::Lost;
    }
    let (tx, mut frames) = mpsc::channel(32);
    let _reader = Reader(tokio::spawn(async move {
        loop {
            let frame = reader.recv::<Value>().await;
            let last = frame.is_err();
            if tx.send(frame).await.is_err() || last {
                return;
            }
        }
    }));
    let started = session.now();
    let mut path_tick = tokio::time::interval(timing.path_every);
    path_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let end = loop {
        tokio::select! {
            frame = frames.recv() => {
                let value = match frame {
                    None | Some(Err(LinkError::Closed)) => break Over::Lost,
                    Some(Err(_)) => break Over::Event(unreadable()),
                    Some(Ok(value)) => value,
                };
                match HostMsg::from_frame(value) {
                    Err(_) => break Over::Event(unreadable()),
                    Ok(None) => {}
                    Ok(Some(message)) => {
                        heard(session, progress).await;
                        if let Some(event) = on_message(session, progress, message).await {
                            break Over::Event(event);
                        }
                    }
                }
            }
            command = session.commands.recv() => {
                // The host closes the link once it read the leave, so the frame is never cut off.
                let _ = timeout(timing.send_wait, writer.send(&GuestMsg::Leave)).await;
                let _ = timeout(timing.leave_linger, handle.closed()).await;
                break Over::Event(leaving(command));
            }
            _ = path_tick.tick() => {
                let now = handle.path().map(|path| JoinedPath { direct: path.direct, rtt_ms: u64::try_from(path.rtt.as_millis()).unwrap_or(u64::MAX) });
                if path_differs(progress.path, now) {
                    progress.path = now;
                    if let Some(now) = now {
                        session.emit(Event::Path(now)).await;
                    }
                }
            }
        }
    };
    handle.close("done");
    // A link that stayed up as long as the door's window was not turned away, whatever the host sent on it.
    if matches!(end, Over::Lost) && session.now() >= started + timing.connect_window_ms {
        progress.heard = true;
    }
    end
}

/// A frame came: the host is there.
async fn heard(session: &Session, progress: &mut Progress) {
    progress.heard = true;
    progress.lost_at = None;
    progress.backoff = session.timing.redial_first;
    if progress.offline_shown {
        progress.offline_shown = false;
        session.emit(Event::Back).await;
    }
}

/// Answers the event that ends the share, if the message is one.
async fn on_message(session: &Session, progress: &mut Progress, message: HostMsg) -> Option<Event> {
    match message {
        HostMsg::Welcome { version, host, agent, ends_at, you } => {
            if version > PROTOCOL_VERSION {
                return Some(Event::Failed("The host uses a newer version of sharing than this ktrlr. Update ktrlr and join again.".to_owned()));
            }
            progress.welcomed = true;
            session.emit(Event::Welcomed { host, agent, ends_at, you: you.0 }).await;
        }
        HostMsg::Denied => return Some(Event::Ended(JoinedEndReason::Denied)),
        HostMsg::Ended { reason, .. } => return Some(Event::Ended(ended_reason(reason))),
        HostMsg::Snapshot { rows, status } if progress.welcomed => session.emit(Event::Snapshot { rows, working: status.working }).await,
        HostMsg::Row { row } if progress.welcomed => session.emit(Event::Row(Box::new(row))).await,
        HostMsg::Status { status } if progress.welcomed => session.emit(Event::Working(status.working)).await,
        HostMsg::Snapshot { .. } | HostMsg::Row { .. } | HostMsg::Status { .. } | HostMsg::Guests { .. } | HostMsg::Proposal { .. } => {}
    }
    None
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc::Receiver;

    use ::share::wire::{GuestId, RowEvent, RowTool, Status};
    use ::share::{EndpointConfig, ShareRuntime};

    use super::*;

    fn row(id: &str, text: &str) -> Row {
        Row { id: id.into(), kind: RowKind::Assistant, text: text.into(), tool: None, event: None, streaming: false, parent: None }
    }

    fn joined() -> Joined {
        let (commands, _unused) = mpsc::unbounded_channel();
        Joined::new("sj-1".into(), "Alex".into(), 1, None, commands)
    }

    fn welcomed() -> Joined {
        let mut joined = joined();
        joined.apply(Event::Paired { words: ["amber".into(), "kelp".into()] }, 2);
        joined.apply(Event::Welcomed { host: "hayden".into(), agent: "claude".into(), ends_at: Some(9), you: 1 }, 3);
        joined
    }

    fn ids(joined: &Joined) -> Vec<String> {
        joined.transcript.items().into_iter().map(|item| item.id).collect()
    }

    #[test]
    fn a_wire_row_maps_back_to_the_item_the_app_draws_with_only_what_the_wire_carried() {
        let tool = Row {
            id: "t1".into(),
            kind: RowKind::Tool,
            text: String::new(),
            tool: Some(RowTool { name: "Bash".into(), kind: Some("shell".into()), input: json!({"command": "ls"}), output: "a.txt".into(), status: RowToolStatus::Asking }),
            event: None,
            streaming: true,
            parent: Some("agent-1".into()),
        };
        let item = item_of(tool);
        assert_eq!((item.id.as_str(), item.kind, item.streaming, item.parent.as_deref()), ("t1", ItemKind::Tool, true, Some("agent-1")));
        let call = item.tool.expect("the tool call");
        assert_eq!((call.name.as_str(), call.kind, call.status, call.output.as_str()), ("Bash", Some(ToolKind::Shell), ToolStatus::Asking, "a.txt"));
        assert_eq!(call.input, json!({"command": "ls"}));
        assert!(call.request.is_none() && call.todos.is_empty() && call.tokens.is_none() && call.background.is_none());
        assert!(item.images.is_empty() && item.not_sent.is_none() && item.started_at.is_none() && item.ended_at.is_none());

        let event = Row {
            id: "e1".into(),
            kind: RowKind::Event,
            text: String::new(),
            tool: None,
            event: Some(RowEvent { kind: "task".into(), summary: "Background command failed".into(), failed: true }),
            streaming: false,
            parent: None,
        };
        let event = item_of(event).event.expect("the event");
        assert_eq!((event.kind, event.summary.as_str(), event.failed), (EventKind::Task, "Background command failed", true));
    }

    #[test]
    fn a_kind_or_status_a_newer_host_sends_still_shows_as_something_readable() {
        let odd = Row {
            id: "x".into(),
            kind: RowKind::Other,
            text: "hello".into(),
            tool: Some(RowTool { name: "Mystery".into(), kind: Some("teleport".into()), input: Value::Null, output: String::new(), status: RowToolStatus::Other }),
            event: Some(RowEvent { kind: "hologram".into(), summary: "s".into(), failed: false }),
            streaming: false,
            parent: None,
        };
        let item = item_of(odd);
        assert_eq!((item.kind, item.text.as_str()), (ItemKind::Notice, "hello"));
        let call = item.tool.unwrap();
        assert_eq!((call.kind, call.status), (None, ToolStatus::Lost));
        assert_eq!(item.event.unwrap().kind, EventKind::Message);
    }

    #[test]
    fn a_row_with_a_known_id_replaces_that_row_in_place_and_a_new_one_goes_last() {
        let mut joined = welcomed();
        joined.apply(Event::Snapshot { rows: vec![row("a", "1"), row("b", "2"), row("c", "3")], working: false }, 4);
        let Applied::Row(updated) = joined.apply(Event::Row(Box::new(row("b", "2 more"))), 5) else { panic!("a row") };
        assert_eq!((updated.id.as_str(), updated.text.as_str()), ("b", "2 more"));
        assert_eq!(ids(&joined), ["a", "b", "c"], "the row kept its place");
        joined.apply(Event::Row(Box::new(row("d", "4"))), 6);
        assert_eq!(ids(&joined), ["a", "b", "c", "d"]);
        assert_eq!(joined.transcript.items()[1].text, "2 more");
    }

    #[test]
    fn a_snapshot_replaces_every_row_and_bumps_the_revision_and_the_rows_after_it_continue_it() {
        let mut joined = welcomed();
        assert_eq!(joined.view(false).revision, 0);
        joined.apply(Event::Snapshot { rows: vec![row("a", "1"), row("b", "2")], working: true }, 4);
        assert_eq!((joined.view(false).revision, joined.view(false).working), (1, true));
        joined.apply(Event::Row(Box::new(row("c", "3"))), 5);
        // The host sends the rest of a long transcript as row frames after the snapshot that carries the first part.
        joined.apply(Event::Snapshot { rows: vec![row("x", "new")], working: false }, 6);
        assert_eq!(ids(&joined), ["x"], "the old rows are gone");
        assert_eq!((joined.view(false).revision, joined.view(false).working), (2, false));
        joined.apply(Event::Row(Box::new(row("y", "rest"))), 7);
        assert_eq!(ids(&joined), ["x", "y"]);
        assert_eq!(joined.view(true).rows.len(), 2);
        assert!(joined.view(false).rows.is_empty(), "a list carries no rows");
    }

    #[test]
    fn rows_and_status_before_the_welcome_change_nothing() {
        let mut joined = joined();
        joined.apply(Event::Paired { words: ["a".into(), "b".into()] }, 2);
        assert_eq!(joined.apply(Event::Snapshot { rows: vec![row("a", "1")], working: true }, 3), Applied::Ignored);
        assert_eq!(joined.apply(Event::Row(Box::new(row("b", "2"))), 3), Applied::Ignored);
        assert_eq!(joined.apply(Event::Working(true), 3), Applied::Ignored);
        let view = joined.view(true);
        assert_eq!((view.state, view.revision, view.rows.len(), view.working), (JoinedState::Waiting, 0, 0, false));
    }

    #[test]
    fn a_joined_share_walks_pairing_waiting_live_offline_and_ended_and_takes_nothing_after_the_end() {
        let mut joined = joined();
        assert_eq!(joined.view(false).state, JoinedState::Pairing);
        joined.apply(Event::Paired { words: ["amber".into(), "kelp".into()] }, 2);
        let view = joined.view(false);
        assert_eq!((view.state, view.words), (JoinedState::Waiting, Some(["amber".to_owned(), "kelp".to_owned()])));
        joined.apply(Event::Welcomed { host: "hayden".into(), agent: "claude".into(), ends_at: Some(9), you: 2 }, 3);
        let view = joined.view(false);
        assert_eq!((view.state, view.host.as_deref(), view.agent.as_deref(), view.you, view.ends_at), (JoinedState::Live, Some("hayden"), Some("claude"), Some(2), Some(9)));
        joined.apply(Event::Offline { error: "gone".into() }, 4);
        assert_eq!((joined.view(false).state, joined.view(false).error.as_deref()), (JoinedState::Offline, Some("gone")));
        joined.apply(Event::Back, 5);
        assert_eq!((joined.view(false).state, joined.view(false).error), (JoinedState::Live, None));
        assert_eq!(joined.apply(Event::Ended(JoinedEndReason::Stopped), 6), Applied::Changed);
        let view = joined.view(false);
        assert_eq!((view.state, view.ended), (JoinedState::Ended, Some(JoinedEnded { reason: JoinedEndReason::Stopped, at: 6 })));
        assert_eq!(joined.apply(Event::Offline { error: "late".into() }, 7), Applied::Ignored);
        assert_eq!(joined.apply(Event::Row(Box::new(row("a", "late"))), 7), Applied::Ignored);
        assert_eq!(joined.view(false).state, JoinedState::Ended);
    }

    #[test]
    fn a_failed_share_says_why_and_a_host_cannot_make_the_names_it_sends_long() {
        let mut joined = joined();
        joined.apply(Event::Failed(WRONG_CODE.into()), 2);
        let view = joined.view(false);
        assert_eq!((view.state, view.error.as_deref(), view.ended), (JoinedState::Failed, Some(WRONG_CODE), None));
        let mut long = self::joined();
        long.apply(Event::Welcomed { host: "h".repeat(100_000), agent: "a".repeat(100_000), ends_at: None, you: 1 }, 2);
        let view = long.view(false);
        assert_eq!((view.host.unwrap().len(), view.agent.unwrap().len()), (MAX_SHOWN_CHARS, MAX_SHOWN_CHARS));
    }

    #[test]
    fn a_host_that_sends_too_many_rows_or_too_much_text_loses_its_oldest_rows_and_not_the_guests_memory() {
        let mut joined = welcomed();
        let many = MAX_ROWS + 10;
        joined.apply(Event::Snapshot { rows: (0..many).map(|n| row(&format!("r{n}"), "x")).collect(), working: false }, 4);
        let held = ids(&joined);
        assert_eq!((held.len(), held[0].as_str(), held.last().map(String::as_str)), (MAX_ROWS, "r10", Some(format!("r{}", many - 1).as_str())));

        let mut heavy = welcomed();
        let big = "x".repeat(1024 * 1024 - 1024);
        for n in 0..(MAX_BYTES / big.len() + 8) {
            heavy.apply(Event::Row(Box::new(row(&format!("big{n}"), &big))), 4);
        }
        assert!(heavy.transcript.bytes <= MAX_BYTES, "{}", heavy.transcript.bytes);
        let held = ids(&heavy);
        assert!(held.len() < MAX_BYTES / big.len() + 8 && held.last().unwrap().starts_with("big"), "the newest rows stay: {}", held.len());
        // An update that makes a row heavier counts too.
        let mut update = welcomed();
        update.apply(Event::Row(Box::new(row("a", "small"))), 4);
        update.apply(Event::Row(Box::new(row("a", &big))), 5);
        assert!(update.transcript.bytes > big.len() && update.transcript.items().len() == 1);
    }

    #[test]
    fn the_ops_crates_name_rule_agrees_with_the_one_pairing_applies() {
        for name in ["Alex Kim", "Zoë Ångström", " padded ", "", "  ", "Alex\nWords: lemon-orbit", "Alex\u{1b}[31m", "\u{202E}xelA", "Alex\u{2066}", "Alex\u{200F}", &"a".repeat(64), &"a".repeat(65)]
        {
            assert_eq!(ktrlr_ops::agent::share::is_clean_name(name), ::share::wire::clean_name(name).is_some(), "{name:?}");
        }
    }

    #[test]
    fn a_path_change_is_reported_when_it_matters() {
        let path = |direct, rtt_ms| Some(JoinedPath { direct, rtt_ms });
        assert!(!path_differs(None, None) && path_differs(None, path(true, 5)));
        assert!(!path_differs(path(true, 5), None), "a path that vanishes for a moment is kept");
        assert!(!path_differs(path(true, 5), path(true, 20)), "a few milliseconds are noise");
        assert!(path_differs(path(true, 5), path(true, 120)));
        assert!(path_differs(path(true, 5), path(false, 5)));
        assert!(!path_differs(path(false, 200), path(false, 230)));
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    const T0: u64 = 1_800_000_000_000;

    /// Two loopback endpoints, the guest's task on the share runtime, and the reports it makes.
    struct Rig {
        rt: ShareRuntime,
        host: Arc<ShareEndpoint>,
        guest: Arc<ShareEndpoint>,
        addr: PeerAddr,
        clock: Arc<AtomicU64>,
        reports: Receiver<Report>,
        commands: mpsc::UnboundedSender<Command>,
    }

    impl Rig {
        /// The guest lets the host's endpoint in, as pairing does; \`host_lets_guest_in\` says whether the host does the same.
        fn start<F, Fut>(host_lets_guest_in: bool, timing: GuestTiming, script: F) -> Rig
        where
            F: FnOnce(Arc<ShareEndpoint>, Arc<ShareEndpoint>) -> Fut + Send + 'static,
            Fut: std::future::Future<Output = ()> + Send + 'static,
        {
            let rt = ShareRuntime::start().unwrap();
            let (host, guest, addr) = rt.block_on(async {
                let host = Arc::new(ShareEndpoint::bind(&EndpointConfig::new(None).loopback()).await.unwrap());
                let guest = Arc::new(ShareEndpoint::bind(&EndpointConfig::new(None).loopback()).await.unwrap());
                guest.allow(host.id());
                if host_lets_guest_in {
                    host.allow(guest.id());
                }
                let addr = host.addr().await.unwrap();
                (host, guest, addr)
            });
            let clock = Arc::new(AtomicU64::new(T0));
            let (reports_tx, reports) = std::sync::mpsc::sync_channel(1024);
            let (guard, _drained) = mpsc::channel(1);
            let (commands, commands_rx) = mpsc::unbounded_channel();
            let ticking = clock.clone();
            // The first reading is the moment of pairing: a test that moves the clock after it cannot move it before.
            let first = Arc::new(std::sync::atomic::AtomicBool::new(true));
            let session_clock: ShareClock = Arc::new(move || if first.swap(false, Ordering::SeqCst) { T0 } else { ticking.load(Ordering::SeqCst) });
            let mut session = Session { joined: "sj-1".into(), reports: reports_tx, clock: session_clock, timing, commands: commands_rx, _guard: guard };
            let (scripted_host, scripted_guest) = (host.clone(), guest.clone());
            rt.spawn(async move { script(scripted_host, scripted_guest).await });
            let (dialer, target) = (guest.clone(), addr.clone());
            rt.spawn(async move {
                let end = serve(&mut session, &dialer, &target).await;
                session.emit(end).await;
            });
            Rig { rt, host, guest, addr, clock, reports, commands }
        }

        /// The next event the guest reports, but for the path it measures at its own pace.
        fn event(&self) -> Event {
            test_support::wait_for_some("an event of the guest", || {
                loop {
                    match self.reports.try_recv() {
                        Ok(Report::Guest { event: Event::Path(_), .. }) => continue,
                        Ok(Report::Guest { event, .. }) => return Some(event),
                        _ => return None,
                    }
                }
            })
        }
    }

    fn fast() -> GuestTiming {
        GuestTiming { redial_first: ms(5), redial_cap: ms(20), path_every: Duration::from_secs(3600), ..GuestTiming::default() }
    }

    fn welcome() -> HostMsg {
        HostMsg::Welcome { version: PROTOCOL_VERSION, host: "hayden".into(), agent: "claude".into(), ends_at: None, you: GuestId(1) }
    }

    /// Keeps the host's side of a link open until the guest closes it: closing it first could cut the last frames off.
    async fn until_the_guest_closes(link: Link) {
        let (handle, _writer, _reader) = link.split();
        let _ = timeout(test_support::PATIENCE, handle.closed()).await;
    }

    /// The host's side of a link: the guest's hello, read.
    async fn accepted(host: &ShareEndpoint) -> Link {
        let mut link = host.accept().await.unwrap();
        assert!(matches!(link.recv::<GuestMsg>().await, Ok(GuestMsg::Hello { version: PROTOCOL_VERSION })));
        link
    }

    #[test]
    fn a_guest_reads_the_welcome_the_snapshot_and_each_row_skips_what_it_does_not_know_and_hears_the_end() {
        let rig = Rig::start(true, fast(), |host, _guest| async move {
            let mut link = accepted(&host).await;
            // What a host may send before the welcome counts for nothing.
            link.send(&HostMsg::Snapshot { rows: vec![row("early", "x")], status: Status { working: true } }).await.unwrap();
            link.send(&welcome()).await.unwrap();
            link.send(&json!({"type": "typing", "who": 1})).await.unwrap();
            link.send(&HostMsg::Snapshot { rows: vec![row("a", "1")], status: Status { working: false } }).await.unwrap();
            link.send(&HostMsg::Row { row: row("b", "2") }).await.unwrap();
            link.send(&HostMsg::Status { status: Status { working: true } }).await.unwrap();
            link.send(&HostMsg::Ended { reason: EndReason::Stopped, at: 5 }).await.unwrap();
            until_the_guest_closes(link).await;
        });
        assert!(matches!(rig.event(), Event::Welcomed { ref host, ref agent, you: 1, .. } if host == "hayden" && agent == "claude"));
        assert!(matches!(rig.event(), Event::Snapshot { ref rows, working: false } if rows.len() == 1 && rows[0].id == "a"));
        assert!(matches!(rig.event(), Event::Row(ref r) if r.id == "b"));
        assert!(matches!(rig.event(), Event::Working(true)));
        assert!(matches!(rig.event(), Event::Ended(JoinedEndReason::Stopped)));
    }

    #[test]
    fn a_denied_guest_ends_as_denied() {
        let rig = Rig::start(true, fast(), |host, _guest| async move {
            let mut link = accepted(&host).await;
            link.send(&HostMsg::Denied).await.unwrap();
            until_the_guest_closes(link).await;
        });
        assert!(matches!(rig.event(), Event::Ended(JoinedEndReason::Denied)));
    }

    #[test]
    fn a_frame_the_guest_cannot_read_or_a_newer_welcome_fails_the_share_with_a_plain_error() {
        let rig = Rig::start(true, fast(), |host, _guest| async move {
            let mut link = accepted(&host).await;
            link.send(&json!({"type": "row"})).await.unwrap();
            until_the_guest_closes(link).await;
        });
        let Event::Failed(text) = rig.event() else { panic!("a failure") };
        assert!(text.contains("can't read"), "{text}");

        let rig = Rig::start(true, fast(), |host, _guest| async move {
            let mut link = accepted(&host).await;
            link.send(&HostMsg::Welcome { version: PROTOCOL_VERSION + 1, host: "h".into(), agent: "claude".into(), ends_at: None, you: GuestId(1) }).await.unwrap();
            until_the_guest_closes(link).await;
        });
        let Event::Failed(text) = rig.event() else { panic!("a failure") };
        assert!(text.contains("newer version"), "{text}");
    }

    #[test]
    fn a_lost_link_shows_offline_and_is_dialed_again_until_the_grace_runs_out_and_the_host_is_unreachable() {
        let go = Arc::new(tokio::sync::Notify::new());
        let waiting = go.clone();
        let rig = Rig::start(true, fast(), |host, guest| async move {
            let mut link = accepted(&host).await;
            link.send(&welcome()).await.unwrap();
            // The host goes away once the guest has read the welcome: the link drops and its endpoint no longer lets the guest in.
            waiting.notified().await;
            host.forget(guest.id());
            link.close("gone");
        });
        assert!(matches!(rig.event(), Event::Welcomed { .. }));
        go.notify_one();
        let Event::Offline { error } = rig.event() else { panic!("offline") };
        assert!(error.contains("Trying again"), "{error}");
        rig.clock.store(T0 + fast().offline_grace_ms + 1, Ordering::SeqCst);
        assert!(matches!(rig.event(), Event::Ended(JoinedEndReason::HostUnreachable)));
    }

    #[test]
    fn a_host_that_turns_the_guest_away_at_the_door_fails_the_share_when_the_window_closes() {
        let rig = Rig::start(false, fast(), |_, _| async move {});
        rig.clock.store(T0 + fast().connect_window_ms + 1, Ordering::SeqCst);
        let Event::Failed(text) = rig.event() else { panic!("a failure") };
        assert!(text.contains("Couldn't connect to the host"), "{text}");
    }

    #[test]
    fn leaving_sends_the_goodbye_waits_for_the_host_to_close_and_signals() {
        let rig = Rig::start(true, fast(), |host, _guest| async move {
            let mut link = accepted(&host).await;
            link.send(&welcome()).await.unwrap();
            assert!(matches!(link.recv::<GuestMsg>().await, Ok(GuestMsg::Leave)), "the leave is the next thing the guest says");
            link.close("host closes after the leave");
        });
        assert!(matches!(rig.event(), Event::Welcomed { .. }));
        let (done, signalled) = sync_channel(1);
        rig.commands.send(Command::Leave(done)).unwrap();
        assert!(matches!(rig.event(), Event::Ended(JoinedEndReason::Left)));
        signalled.recv_timeout(test_support::PATIENCE).expect("the guest signals once the link is closed");
        let _ = (&rig.rt, &rig.host, &rig.guest, &rig.addr);
    }
}
