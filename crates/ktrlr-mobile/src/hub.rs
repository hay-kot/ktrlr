//! The hub as the app sees it: one live link to a ktrl daemon, kept up across drops, with the state the screens show.
//!
//! The link comes from a [`LinkFactory`] (the ssh transport, or the poke build's TCP link). The hub reads sessions, machines and
//! loose terminals, follows the daemon's events to keep that snapshot current, and pushes each change to a [`HubListener`]. When
//! the link drops it reconnects with backoff and reads everything again. The last snapshot persists in a cache file so a cold
//! start shows something, marked by the time it is as of. Nothing is queued: a call made while the hub is not connected fails
//! with `unavailable`.
//!
//! The Needs you items are part of every snapshot. They come from the sessions, `ask.list`, the unread plugin notifications, the
//! screens of blocked terminals (`terminal.read`, once per report and with each full read) and the pending requests of blocked conversation sessions
//! (`conversation.show`); [`needs_you`](crate::needs_you) turns that evidence into items.

use crate::model::{self, HubError, LooseTerminal, Snapshot};
use crate::needs_you::{self, Answer, Evidence, Reading, ScreenReading};
use crate::rpc::{Notice, Notices, RpcClient};
use crate::terminal::{TermPalette, Terminal, TerminalListener};
use crate::terminal_question::{self, Screen, TerminalQuestion};
use crate::transport::{CoreStream, CoreStreams, LinkFactory};
use core_client::{ConnectOptions, Core};
use ktrlr_proto::{ErrorKind, Topic};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{Notify, watch};
use tokio::time::{Instant, sleep, sleep_until, timeout};

const CACHE_VERSION: u32 = 1;
const ASK_RETRY: Duration = Duration::from_secs(10);
const ASK_RETRY_MAX: Duration = Duration::from_secs(120);

/// When the asks are listed again for a connected machine that did not answer: no event says that it is quick again.
#[derive(Clone, Copy, Default)]
struct AskRetry {
    /// The last wait. It grows, since a machine whose ktrl has no `ask.list` never answers.
    last: Option<Duration>,
    due: Option<Instant>,
}

impl AskRetry {
    /// A wait that already runs keeps its length.
    fn listed(&mut self, unanswered: bool) {
        if !unanswered {
            *self = AskRetry::default();
        } else if self.due.is_none() {
            let next = self.last.map_or(ASK_RETRY, |last| (last * 2).min(ASK_RETRY_MAX));
            *self = AskRetry { last: Some(next), due: Some(Instant::now() + next) };
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Enum)]
pub enum LinkState {
    Connecting,
    Connected {
        kex: String,
        post_quantum: bool,
    },
    /// The link dropped and the hub is trying again.
    Reconnecting,
    /// The last attempt failed; the next one follows after a pause, or at once on `wake`.
    Offline {
        reason: String,
    },
}

#[uniffi::export(with_foreign)]
pub trait HubListener: Send + Sync {
    fn on_link(&self, link: LinkState);
    fn on_snapshot(&self, snapshot: Snapshot);
}

#[derive(Clone, Debug)]
pub struct HubOptions {
    pub backoff_initial: Duration,
    pub backoff_max: Duration,
    /// The daemon sends a heartbeat every 15 s; a link that stays silent this long is dead.
    pub silence_limit: Duration,
    /// How long `wake` waits for an answer before it calls a link that looks open dead.
    pub probe_timeout: Duration,
    /// Opening the link, hello, the subscription and the first read.
    pub connect_timeout: Duration,
    /// What the Connected link state names, until the transport knows better.
    pub kex: String,
    pub post_quantum: bool,
    /// Read the names people gave their agents and terminals, over a terminal channel that is open only for the read.
    pub read_names: bool,
}

impl Default for HubOptions {
    fn default() -> HubOptions {
        HubOptions {
            backoff_initial: Duration::from_secs(1),
            backoff_max: Duration::from_secs(30),
            silence_limit: Duration::from_secs(45),
            probe_timeout: Duration::from_secs(5),
            connect_timeout: Duration::from_secs(20),
            kex: "none".into(),
            post_quantum: false,
            read_names: false,
        }
    }
}

/// The terminal channel to the hub's core. Each open terminal holds the lease, and the hub only a `Weak`, so the channel closes when
/// its last terminal does (or at `stop`, or when the core ends it) and the next terminal opens a new one.
pub(crate) struct CoreLease {
    pub(crate) core: Arc<Core>,
    shutdown: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl CoreLease {
    fn close(&self) {
        if let Some(shutdown) = self.shutdown.lock().unwrap().take() {
            shutdown();
        }
    }
}

impl Drop for CoreLease {
    fn drop(&mut self) {
        self.close();
    }
}

/// Which of the session rows on show are newer than a read of the lists that is still under way. The turns are the ones of `Evidence`.
#[derive(Default)]
struct RowTurns {
    /// The turn of the lists the rows come from.
    listed: u64,
    /// The turn of each session that an event changed since, also one that it deleted.
    sessions: HashMap<String, u64>,
}

struct State {
    snapshot: Snapshot,
    rows: RowTurns,
    link: LinkState,
    client: Option<Arc<RpcClient>>,
}

pub(crate) struct Inner {
    links: Arc<dyn LinkFactory>,
    cores: Option<Arc<dyn CoreStreams>>,
    listener: Arc<dyn HubListener>,
    cache: Option<PathBuf>,
    options: HubOptions,
    state: Mutex<State>,
    wake: Notify,
    /// Taken before `state` by whoever needs both.
    evidence: Mutex<Evidence>,
    /// Held while the keys of one answer go to a terminal.
    answering: tokio::sync::Mutex<()>,
    ask_retry: watch::Sender<AskRetry>,
    names: Mutex<crate::parts::Names>,
    /// Asks the connection's task to read the names again.
    unnamed: Notify,
    core: Mutex<std::sync::Weak<CoreLease>>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    pub(crate) conversations: crate::conversation::Registry,
}

#[derive(uniffi::Object)]
pub struct Hub {
    inner: Arc<Inner>,
    /// Set for a hub over ssh: what `connect` and `pin_host_key` act on.
    pub(crate) ssh: std::sync::OnceLock<Arc<crate::ssh::SshLinks>>,
}

impl Hub {
    /// A hub over any link. `cores` opens the terminal channel when a terminal is opened; without it terminals are unsupported.
    pub fn new_with(links: Arc<dyn LinkFactory>, cores: Option<Arc<dyn CoreStreams>>, listener: Arc<dyn HubListener>, cache: Option<PathBuf>, options: HubOptions) -> Arc<Hub> {
        let snapshot = cache.as_deref().and_then(read_cache).unwrap_or_default();
        let state = State { snapshot, rows: RowTurns::default(), link: LinkState::Offline { reason: "not connected yet".into() }, client: None };
        let inner = Inner {
            links,
            cores,
            listener,
            cache,
            options,
            state: Mutex::new(state),
            wake: Notify::new(),
            evidence: Mutex::new(Evidence::default()),
            answering: tokio::sync::Mutex::new(()),
            ask_retry: watch::Sender::default(),
            names: Mutex::default(),
            unnamed: Notify::new(),
            core: Mutex::new(std::sync::Weak::new()),
            task: Mutex::new(None),
            conversations: Default::default(),
        };
        Arc::new(Hub { inner: Arc::new(inner), ssh: std::sync::OnceLock::new() })
    }

    pub(crate) fn inner(&self) -> Arc<Inner> {
        self.inner.clone()
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl Hub {
    /// Starts the link: connect, read, follow events, reconnect. The listener hears every change. Does nothing when already started.
    pub async fn start(&self) {
        self.inner.begin(None);
    }

    /// Ends the link and the terminal channel. `start` begins again.
    pub async fn stop(&self) {
        self.inner.stop(true);
    }

    /// Reads sessions, machines and loose terminals again. Fails with `unavailable` while the hub is not connected.
    pub async fn refresh(&self) -> Result<(), HubError> {
        let client = self.inner.client().ok_or_else(|| HubError::unavailable("the hub is not connected"))?;
        let turn = self.inner.next_turn();
        let mut snapshot = read_all(&client).await?;
        self.inner.complete(&client, &mut snapshot, Dirty::ALL, Some(turn)).await;
        self.inner.publish(snapshot);
        self.inner.unnamed.notify_one();
        Ok(())
    }

    /// Sends an answer. Fails with `unavailable` while the hub is not connected, and with the daemon's kind otherwise (`not_found` or
    /// `conflict` mean it was answered elsewhere). Nothing is queued. The daemon's events bring the item's removal. For a terminal's menu
    /// this returns once the terminal took the answer, and the snapshot already has its next question or no item; `conflict` means that
    /// the terminal asks something else now, and the snapshot has what it asks. It got no key for that question, but it can have got
    /// some for the one before. `unanswered` means that a key or the text went out and can still arrive.
    pub async fn answer(&self, answer: Answer) -> Result<(), HubError> {
        let client = self.inner.client().ok_or_else(|| HubError::unavailable("the hub is not connected"))?;
        match &answer {
            Answer::Terminal { terminal, seen, picks, text } => self.inner.answer_terminal(&client, terminal, seen, picks, text.as_deref()).await,
            _ => {
                let (method, params) = answer_call(&answer).expect("every other answer is one call");
                client.call(method, params).await?;
                Ok(())
            }
        }
    }

    /// Reads what a blocked terminal asks again: no event says that a person answered in the terminal itself or on another device while
    /// the agent goes on to its next question. Does nothing for a terminal that does not wait, or while an answer goes to one.
    pub async fn recheck_question(&self, terminal: String) -> Result<(), HubError> {
        let client = self.inner.client().ok_or_else(|| HubError::unavailable("the hub is not connected"))?;
        let Ok(_free) = self.inner.answering.try_lock() else { return Ok(()) };
        if needs_you::screen_key(&self.inner.snapshot(), &terminal).is_some() {
            let look = self.inner.look_settled(&client, &terminal).await?;
            self.inner.keep_look(&terminal, look);
        }
        Ok(())
    }

    /// Attaches a terminal at the phone's size. Opens the core channel on first use and again after it dropped.
    pub async fn open_terminal(&self, address: String, cols: u16, rows: u16, palette: TermPalette, listener: Arc<dyn TerminalListener>) -> Result<Arc<Terminal>, HubError> {
        if self.inner.client().is_none() {
            return Err(HubError::unavailable("the hub is not connected"));
        }
        let inner = self.inner.clone();
        let terminal = tokio::task::spawn_blocking(move || {
            let lease = inner.core_link()?;
            Terminal::open_leased(lease.core.clone(), lease, &address, cols, rows, &palette, listener).map_err(|message| HubError::Failed { kind: "unavailable".into(), message })
        })
        .await
        .map_err(|e| HubError::unavailable(e.to_string()))??;
        Ok(Arc::new(terminal))
    }
}

#[uniffi::export]
impl Hub {
    /// The state as last read, or as the cache file held it before the first read. `as_of_ms` is 0 with neither.
    pub fn snapshot(&self) -> Snapshot {
        self.inner.state.lock().unwrap().snapshot.clone()
    }

    pub fn link(&self) -> LinkState {
        self.inner.state.lock().unwrap().link.clone()
    }

    /// The app came to the foreground or the network changed. A hub that is waiting to retry tries now. A connected one asks
    /// the daemon something, because a link that slept in the background may look open and be dead, and drops it when it
    /// does not answer.
    pub fn wake(&self) {
        self.inner.wake.notify_one();
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        self.inner.stop(false);
    }
}

impl Inner {
    pub(crate) fn client(&self) -> Option<Arc<RpcClient>> {
        self.state.lock().unwrap().client.clone()
    }

    /// Starts the link's task unless it runs. With `failed`, an attempt the caller made itself just ended that way: the task
    /// shows it and waits out the first backoff before its own attempt.
    pub(crate) fn begin(self: &Arc<Inner>, failed: Option<String>) {
        let mut task = self.task.lock().unwrap();
        if task.is_none() {
            *task = Some(tokio::spawn(run(self.clone(), failed)));
        }
    }

    pub(crate) fn stop(&self, notify: bool) {
        if let Some(task) = self.task.lock().unwrap().take() {
            task.abort();
        }
        if let Some(lease) = self.core.lock().unwrap().upgrade() {
            lease.close();
        }
        self.state.lock().unwrap().client = None;
        if notify {
            self.set_link(LinkState::Offline { reason: "stopped".into() });
        }
    }

    fn set_link(&self, link: LinkState) {
        {
            let mut state = self.state.lock().unwrap();
            if state.link == link {
                return;
            }
            state.link = link.clone();
        }
        self.listener.on_link(link);
    }

    /// Replaces the snapshot, stamps it with the time, saves it and tells the listener.
    fn publish(&self, mut snapshot: Snapshot) {
        snapshot.as_of_ms = now_ms();
        {
            // An answer can have changed the evidence since `complete` let go of it.
            let evidence = self.evidence.lock().unwrap();
            let mut state = self.state.lock().unwrap();
            snapshot.needs_you = needs_you::derive(&snapshot, &evidence);
            crate::parts::apply_names(&mut snapshot, &state.snapshot, &self.names.lock().unwrap());
            if crate::parts::has_new_parts(&snapshot, &state.snapshot) {
                self.unnamed.notify_one();
            }
            state.snapshot = snapshot.clone();
        }
        self.announce(snapshot);
    }

    fn announce(&self, snapshot: Snapshot) {
        if let Some(path) = &self.cache {
            write_cache(path, &snapshot);
        }
        self.listener.on_snapshot(snapshot);
    }

    pub(crate) fn has_cores(&self) -> bool {
        self.cores.is_some()
    }

    pub(crate) fn snapshot(&self) -> Snapshot {
        self.state.lock().unwrap().snapshot.clone()
    }

    /// Keeps what the machines' documents say and pushes a snapshot when that changes a row.
    pub(crate) fn learn_names(&self, read: crate::parts::Names) {
        self.names.lock().unwrap().extend(read);
        let named = {
            let mut state = self.state.lock().unwrap();
            let mut named = state.snapshot.clone();
            crate::parts::apply_names(&mut named, &state.snapshot, &self.names.lock().unwrap());
            if named == state.snapshot {
                return;
            }
            state.snapshot = named.clone();
            named
        };
        self.announce(named);
    }

    /// Keeps what a terminal's screen says now and pushes a snapshot when that changes an item.
    fn keep_look(&self, address: &str, look: Look) {
        self.show_look(address, look, false);
    }

    /// `taken`: this look is the first one after the terminal took an answer. The new round and the screen without the answered question
    /// go in together, or a snapshot between them would show that question as a new one.
    fn show_look(&self, address: &str, look: Look, taken: bool) {
        let asked = {
            let mut evidence = self.evidence.lock().unwrap();
            let mut state = self.state.lock().unwrap();
            if taken {
                *evidence.rounds.entry(address.to_owned()).or_default() += 1;
            }
            let Some(key) = needs_you::screen_key(&state.snapshot, address) else { return };
            needs_you::keep_newer_screens(&mut evidence.screens, vec![(address.to_owned(), ScreenReading::new(key, look.turn, look.text))]);
            let needs_you = needs_you::derive(&state.snapshot, &evidence);
            if needs_you == state.snapshot.needs_you {
                return;
            }
            state.snapshot.needs_you = needs_you;
            state.snapshot.clone()
        };
        self.announce(asked);
    }

    async fn look(&self, client: &RpcClient, address: &str) -> Result<Look, HubError> {
        let turn = self.next_turn();
        let reply = self.terminal_call(client, "terminal.read", json!({"terminal": address, "lines": 0})).await?;
        let text = reply["text"].as_str().unwrap_or_default().to_owned();
        Ok(Look { turn, screen: terminal_question::read_screen(&text), text })
    }

    /// A read can catch the terminal between two drawings, and one with nothing on it would drop a question that still waits: a screen
    /// that went quiet has to be so twice.
    async fn look_settled(&self, client: &RpcClient, address: &str) -> Result<Look, HubError> {
        let look = self.look(client, address).await?;
        let asked = self.evidence.lock().unwrap().screens.get(address).is_some_and(|r| r.asked);
        if look.screen != Screen::Quiet || !asked {
            return Ok(look);
        }
        sleep(REDRAW).await;
        self.look(client, address).await
    }

    async fn terminal_call(&self, client: &RpcClient, method: &'static str, params: Value) -> Result<Value, HubError> {
        timeout(self.options.probe_timeout, client.call(method, params)).await.map_err(|_| HubError::unavailable("the hub did not answer in time"))?.map_err(HubError::from)
    }

    /// Answers the menu of a terminal the way a person does, with its keys, and looks before each key: the terminal gets none for a
    /// question other than `seen`. Ends when the terminal took the answer. One round trip lies between a look and its key, since
    /// herdr-core has no key press that asks for a screen.
    async fn answer_terminal(&self, client: &RpcClient, address: &str, seen: &str, picks: &[String], text: Option<&str>) -> Result<(), HubError> {
        let _one_at_a_time = self.answering.lock().await;
        let answer = TerminalAnswer { inner: self, client, address, seen };
        let given = answer.give(picks, text).await;
        // Also after a failure: the person sees what the terminal asks now.
        if let Ok(look) = self.look_settled(client, address).await {
            self.keep_look(address, look);
        }
        given
    }

    pub(crate) fn core_link(&self) -> Result<Arc<CoreLease>, HubError> {
        let mut slot = self.core.lock().unwrap();
        if let Some(lease) = slot.upgrade().filter(|lease| !lease.core.is_closed()) {
            return Ok(lease);
        }
        if let Some(old) = slot.upgrade() {
            old.close();
        }
        let cores = self.cores.as_ref().ok_or_else(|| HubError::Failed { kind: "unsupported".into(), message: "this hub link has no terminal channel".into() })?;
        let CoreStream { reader, writer, shutdown, explain } = cores.open().map_err(|e| HubError::unavailable(format!("cannot reach the hub's terminals: {e}")))?;
        match Core::connect_stream(reader, writer, ConnectOptions { hello_timeout: Some(Duration::from_secs(15)) }) {
            Ok(core) => {
                let lease = Arc::new(CoreLease { core, shutdown: Mutex::new(Some(shutdown)) });
                *slot = Arc::downgrade(&lease);
                Ok(lease)
            }
            Err(error) => {
                let why = explain.map(|explain| explain()).filter(|why| !why.is_empty()).map_or_else(|| error.to_string(), |why| format!("{why} ({error})"));
                shutdown();
                Err(HubError::unavailable(format!("the hub's terminals did not answer: {why}")))
            }
        }
    }

    fn backoff(&self, failures: u32) -> Duration {
        if failures == 0 {
            return Duration::ZERO;
        }
        let steps = (failures - 1).min(16);
        self.options.backoff_initial.saturating_mul(1 << steps).min(self.options.backoff_max)
    }

    /// One connection from open to drop. Always ends with the reason the link is gone, and whether it ever got to Connected.
    async fn session(self: &Arc<Inner>) -> (bool, String) {
        let connected = std::sync::atomic::AtomicBool::new(false);
        let reason = self.session_inner(&connected).await.unwrap_err();
        (connected.load(std::sync::atomic::Ordering::Relaxed), reason)
    }

    async fn session_inner(self: &Arc<Inner>, connected: &std::sync::atomic::AtomicBool) -> Result<std::convert::Infallible, String> {
        // The daemon turns an events connection into notifications only, so calls and events get a connection each.
        let setup = async {
            let (client, call_notices) = self.open_client("calls").await?;
            let (events, notices) = self.open_client("events").await?;
            events.subscribe(vec![Topic::Sessions, Topic::Machines, Topic::Notifications, Topic::Workspaces]).await.map_err(|e| format!("cannot follow the hub: {}", e.message))?;
            {
                // A machine that is slow now does not list its asks, and they still wait.
                let mut evidence = self.evidence.lock().unwrap();
                *evidence =
                    Evidence { asks: std::mem::take(&mut evidence.asks), turns: evidence.turns, asks_turn: evidence.asks_turn, rounds: std::mem::take(&mut evidence.rounds), ..Evidence::default() };
            }
            self.ask_retry.send_replace(AskRetry::default());
            let turn = self.next_turn();
            let mut snapshot = read_all(&client).await.map_err(|e| e.to_string())?;
            self.complete(&client, &mut snapshot, Dirty::ALL, Some(turn)).await;
            drop(call_notices);
            Ok::<_, String>((client, events, notices, snapshot))
        };
        let (client, _events, mut notices, snapshot) = match timeout(self.options.connect_timeout, setup).await {
            Ok(opened) => opened?,
            Err(_) => return Err(self.unanswered("the hub did not answer in time".into()).await),
        };
        let client = Arc::new(client);
        self.state.lock().unwrap().client = Some(client.clone());
        connected.store(true, std::sync::atomic::Ordering::Relaxed);
        self.publish(snapshot);
        let (kex, post_quantum) = self.links.negotiated().unwrap_or_else(|| (self.options.kex.clone(), self.options.post_quantum));
        self.set_link(LinkState::Connected { kex, post_quantum });
        self.conversations.reload();
        let _names = self.options.read_names.then(|| NamesTask(tokio::spawn(follow_names(self.clone()))));

        let mut deadline = Instant::now() + self.options.silence_limit;
        loop {
            tokio::select! {
                notice = notices.recv() => {
                    let Some(notice) = notice else { return Err("the hub closed the events connection".into()) };
                    deadline = Instant::now() + self.options.silence_limit;
                    self.follow(&client, &mut notices, notice).await?;
                }
                _ = client.closed() => return Err("the hub closed the connection".into()),
                _ = sleep_until(deadline) => return Err(self.unanswered(format!("the hub went quiet for {} s", self.options.silence_limit.as_secs())).await),
                _ = self.asks_due() => {
                    self.ask_retry.send_modify(|retry| retry.due = None);
                    let mut snapshot = self.snapshot();
                    self.complete(&client, &mut snapshot, Dirty { asks: true, ..Dirty::default() }, None).await;
                    self.publish(snapshot);
                }
                _ = self.wake.notified() => {
                    let turn = self.next_turn();
                    let Ok(read) = timeout(self.options.probe_timeout, read_all(&client)).await else { return Err(self.unanswered("the hub did not answer".into()).await) };
                    let mut snapshot = read.map_err(|e| e.to_string())?;
                    self.complete(&client, &mut snapshot, Dirty::ALL, Some(turn)).await;
                    deadline = Instant::now() + self.options.silence_limit;
                    self.publish(snapshot);
                    self.unnamed.notify_one();
                }
            }
        }
    }

    async fn asks_due(&self) {
        let mut retry = self.ask_retry.subscribe();
        loop {
            let due = retry.borrow_and_update().due;
            let wait = async {
                match due {
                    Some(due) => sleep_until(due).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = wait => return,
                _ = retry.changed() => {}
            }
        }
    }

    /// The link looked open and did not answer, as after the phone slept or changed network: the factory gives up what lies
    /// under it, so the reconnect does not wait on the same dead connection. Answers `reason`.
    async fn unanswered(&self, reason: String) -> String {
        self.links.unresponsive().await;
        reason
    }

    async fn open_client(&self, what: &str) -> Result<(RpcClient, Notices), String> {
        let link = self.links.open().await.map_err(|e| format!("cannot reach the hub: {e}"))?;
        let (client, notices) = RpcClient::over(link);
        client.hello().await.map_err(|e| format!("the hub did not say hello on the {what} connection: {}", e.message))?;
        Ok((client, notices))
    }

    /// Applies a notice and every one already waiting behind it, then pushes one snapshot.
    async fn follow(&self, client: &RpcClient, notices: &mut Notices, first: Notice) -> Result<(), String> {
        let mut snapshot = self.state.lock().unwrap().snapshot.clone();
        let (mut changed, mut reread) = (false, false);
        let mut dirty = Dirty::default();
        let mut lost_events = false;
        let mut next = Some(first);
        while let Some(notice) = next.take() {
            self.conversations.route(&notice);
            self.take_ask(&notice);
            self.take_row_turn(&notice);
            lost_events |= matches!(notice.method.as_str(), "missed" | "snapshot");
            match apply_notice(&mut snapshot, &notice, &mut dirty) {
                Applied::Unchanged => {}
                Applied::Changed => changed = true,
                Applied::Reread => reread = true,
            }
            next = notices.try_recv().ok();
        }
        self.conversations.flush();
        if lost_events {
            self.conversations.reload();
        }
        let mut listed = None;
        if reread {
            listed = Some(self.next_turn());
            snapshot = read_all(client).await.map_err(|e| e.to_string())?;
            dirty = Dirty::ALL;
            changed = true;
        }
        if changed {
            self.complete(client, &mut snapshot, dirty, listed).await;
            self.publish(snapshot);
        }
        Ok(())
    }

    /// An `ask.changed` carries the whole ask, and the list that follows says nothing of a machine that is slow to answer.
    fn take_ask(&self, notice: &Notice) {
        let data = &notice.params["data"];
        if notice.method != "event" || notice.params["type"] != "ask.changed" || !data["status"].is_string() {
            return;
        }
        let mut evidence = self.evidence.lock().unwrap();
        evidence.turns += 1;
        evidence.asks_turn = evidence.turns;
        evidence.asks.retain(|ask| data["id"] != ask.id.as_str());
        evidence.asks.extend(needs_you::decode_asks(&json!({"asks": [data]})));
    }

    fn next_turn(&self) -> u64 {
        let mut evidence = self.evidence.lock().unwrap();
        evidence.turns += 1;
        evidence.turns
    }

    /// The row a session event carries is newer than the one of a read that started before it.
    fn take_row_turn(&self, notice: &Notice) {
        if notice.method != "event" || !matches!(notice.params["type"].as_str(), Some("session.created" | "session.updated" | "session.deleted")) {
            return;
        }
        if let Some(id) = notice.params["data"]["id"].as_str() {
            let turn = self.next_turn();
            self.state.lock().unwrap().rows.sessions.insert(id.to_owned(), turn);
        }
    }

    /// Puts the rows on show that are newer than the lists of `turn` in place of what those lists say.
    fn keep_newer_rows(&self, snapshot: &mut Snapshot, turn: u64) {
        let mut state = self.state.lock().unwrap();
        let State { snapshot: shown, rows, .. } = &mut *state;
        if rows.listed > turn {
            snapshot.sessions = shown.sessions.clone();
            snapshot.machines = shown.machines.clone();
            snapshot.loose_terminals = shown.loose_terminals.clone();
            return;
        }
        rows.listed = turn;
        rows.sessions.retain(|_, changed| *changed > turn);
        for id in rows.sessions.keys() {
            let listed = snapshot.sessions.iter().position(|s| &s.id == id);
            match (listed, shown.sessions.iter().find(|s| &s.id == id)) {
                (Some(at), Some(row)) => snapshot.sessions[at] = row.clone(),
                (None, Some(row)) => snapshot.sessions.push(row.clone()),
                (Some(at), None) => drop(snapshot.sessions.remove(at)),
                (None, None) => {}
            }
        }
    }

    /// Fills in the workspace names and reads the evidence for `snapshot.needs_you`, which `publish` derives: what `dirty` names and what a
    /// blocked terminal or conversation still lacks. A read that fails or times out keeps what the hub had; the next change tries it again. `rows` is the turn of the lists
    /// that `snapshot` was read from, None when it holds the rows on show.
    async fn complete(&self, client: &RpcClient, snapshot: &mut Snapshot, dirty: Dirty, rows: Option<u64>) {
        let patience = self.options.probe_timeout;
        let call = |method: &'static str, params: Value| async move { timeout(patience, client.call(method, params)).await.ok() };
        let mut evidence = {
            let mut held = self.evidence.lock().unwrap();
            held.turns += 1;
            held.clone()
        };
        let turn = evidence.turns;
        // The rows say which conversations to read, so a reading of requests is no newer than the lists the rows came from.
        let seen = rows.unwrap_or(turn);
        let mut listed = None;
        if dirty.requests {
            evidence.requests.clear();
        }
        if rows.is_some() {
            evidence.screens.clear();
        }
        let (workspaces, asks, approvals) =
            tokio::join!(async { if dirty.workspaces { call("workspace.list", json!({})).await } else { None } }, async { if dirty.asks { call("ask.list", json!({})).await } else { None } }, async {
                if dirty.approvals { call("notification.list", json!({"unread": true, "kind": "mod"})).await } else { None }
            },);
        match workspaces {
            Some(Ok(reply)) => snapshot.workspaces = model::decode_workspace_names(&reply),
            _ if dirty.workspaces => snapshot.workspaces = self.state.lock().unwrap().snapshot.workspaces.clone(),
            _ => {}
        }
        match asks {
            Some(Ok(reply)) => {
                let silent: Vec<&Value> = reply["machines"].as_array().into_iter().flatten().filter(|m| m["error"].is_string()).collect();
                listed = Some((silent.iter().filter_map(|m| m["name"].as_str().map(str::to_owned)).collect(), needs_you::decode_asks(&reply)));
                // An offline machine sends a snapshot when it comes back. One that was only slow sends nothing.
                let unanswered = silent.iter().any(|m| m["state"] == "connected");
                self.ask_retry.send_modify(|retry| retry.listed(unanswered));
            }
            Some(Err(error)) if error.kind() == ktrlr_proto::ErrorKind::UnknownMethod => listed = Some((Vec::new(), Vec::new())),
            _ if dirty.asks => self.ask_retry.send_modify(|retry| retry.listed(true)),
            _ => {}
        }
        let (mut screens, mut requests) = (Vec::new(), Vec::new());
        for (address, key) in needs_you::screens_to_read(snapshot, &evidence) {
            if let Ok(look) = self.look_settled(client, &address).await {
                screens.push((address, ScreenReading::new(key, look.turn, look.text)));
            }
        }
        for (session, agent, key) in needs_you::conversations_to_read(snapshot, &evidence) {
            match call("conversation.show", json!({"session": session, "agent": agent})).await {
                Some(Ok(reply)) => requests.push(((session, agent), Reading { key, turn: seen, value: needs_you::decode_requests(&reply) })),
                // An agent that moved to its terminal has no conversation to read: that answer is final until the session changes.
                Some(Err(error)) if error.kind() != ktrlr_proto::ErrorKind::Unavailable => requests.push(((session, agent), Reading { key, turn: seen, value: Vec::new() })),
                _ => {}
            }
        }
        // An event, or another `complete`, can have changed the rows and the evidence while this one read.
        let mut held = self.evidence.lock().unwrap();
        if let Some(turn) = rows {
            self.keep_newer_rows(snapshot, turn);
        }
        if let Some((silent, asks)) = listed.filter(|_| held.asks_turn < turn) {
            let silent: Vec<String> = silent;
            held.asks.retain(|ask| silent.contains(&ask.machine));
            held.asks.extend(asks);
            held.asks_turn = turn;
        }
        if let Some(Ok(reply)) = approvals.filter(|_| held.approvals_turn < turn) {
            held.approvals = needs_you::decode_approvals(&reply);
            held.approvals_turn = turn;
        }
        needs_you::keep_newer_screens(&mut held.screens, screens);
        if held.requests_turn < seen {
            if dirty.requests {
                held.requests.retain(|_, reading| reading.turn > seen);
                held.requests_turn = seen;
            }
            needs_you::keep_newer(&mut held.requests, requests);
        }
        needs_you::prune(snapshot, &mut held);
    }
}

/// What a batch of events says is out of date besides the sessions.
#[derive(Clone, Copy, Default)]
struct Dirty {
    asks: bool,
    approvals: bool,
    requests: bool,
    workspaces: bool,
}

impl Dirty {
    const ALL: Dirty = Dirty { asks: true, approvals: true, requests: true, workspaces: true };
}

/// A terminal's screen at one moment, with the turn the read started in.
struct Look {
    turn: u64,
    text: String,
    screen: Screen,
}

/// How long a program may take to draw its screen again.
const REDRAW: Duration = Duration::from_millis(250);
const LOOK_AGAIN: Duration = Duration::from_millis(50);
/// How long a terminal may take to show that it took a key.
const TAKEN_LIMIT: Duration = Duration::from_secs(5);
/// How long `terminal.send` may take. It waits some 5 s for the agent to report a new turn, which one that goes on to its next question
/// never does.
const TEXT_LIMIT: Duration = Duration::from_secs(15);

struct TerminalAnswer<'a> {
    inner: &'a Inner,
    client: &'a RpcClient,
    address: &'a str,
    seen: &'a str,
}

/// What a wait for a menu ended with.
enum Watched {
    Ready(TerminalQuestion),
    /// The question is gone, and this is what the terminal shows.
    Gone(Look),
}

fn asks_something_else() -> HubError {
    HubError::Failed { kind: "conflict".into(), message: "The terminal asks something else now. Nothing was sent.".into() }
}

fn not_taken() -> HubError {
    HubError::Failed { kind: "not_taken".into(), message: "The terminal did not take the answer. Open it to answer there.".into() }
}

impl TerminalAnswer<'_> {
    async fn give(&self, picks: &[String], text: Option<&str>) -> Result<(), HubError> {
        let menu = self.asked(self.inner.look(self.client, self.address).await?.screen)?;
        if menu.typing {
            return Err(HubError::Failed { kind: "not_taken".into(), message: "Someone types an answer in the terminal. Nothing was sent.".into() });
        }
        match text {
            Some(text) if picks.is_empty() && !menu.multi => self.give_text(&menu, text).await,
            Some(_) => Err(not_taken()),
            None if menu.multi => self.give_checks(menu, picks).await,
            None => {
                let [pick] = picks else { return Err(not_taken()) };
                self.press(&digit_of(&menu, pick)?.to_string()).await?;
                self.taken().await
            }
        }
    }

    /// The text goes over a connection of its own: the daemon answers one connection's calls in order, so on the shared one no look at
    /// the terminal and no `wake` would get a reply before `terminal.send` ends. It opens before the first key, so that the terminal is
    /// not left in its row for words when it cannot.
    async fn give_text(&self, menu: &TerminalQuestion, text: &str) -> Result<(), HubError> {
        let words = menu.other.ok_or_else(asks_something_else)?.to_string();
        let opened = timeout(self.inner.options.probe_timeout, self.inner.open_client("answer")).await;
        let (sender, _notices) = opened.map_err(|_| HubError::unavailable("the hub did not answer in time"))?.map_err(HubError::unavailable)?;
        self.press(&words).await?;
        self.until(|menu| menu.typing).await?;
        let sent = async {
            let call = sender.call("terminal.send", json!({"terminal": self.address, "text": text, "force": true}));
            timeout(TEXT_LIMIT, call).await.map_err(|_| HubError::unanswered("The hub did not answer. The text may still arrive."))?.map_err(HubError::from)
        };
        tokio::select! {
            sent = sent => {
                sent?;
                self.taken().await
            }
            Ok(Watched::Gone(look)) = self.watch(|_| false) => {
                self.took(look);
                Ok(())
            }
        }
    }

    /// Each checkbox is turned and seen to turn before the next key, and the row that sends them comes last, so a key that got lost
    /// never sends a part of the answer.
    async fn give_checks(&self, mut menu: TerminalQuestion, picks: &[String]) -> Result<(), HubError> {
        if menu.hidden > 0 || picks.is_empty() {
            return Err(not_taken());
        }
        let wanted = picks.iter().map(|pick| digit_of(&menu, pick)).collect::<Result<Vec<u8>, _>>()?;
        let is_on = |menu: &TerminalQuestion, digit: u8| menu.options.iter().any(|o| o.digit == digit && o.picked == Some(true));
        for digit in menu.options.iter().map(|o| o.digit).collect::<Vec<_>>() {
            let on = wanted.contains(&digit);
            if is_on(&menu, digit) != on {
                self.press(&digit.to_string()).await?;
                menu = self.until(|menu| is_on(menu, digit) == on).await?;
            }
        }
        if menu.options.iter().any(|o| is_on(&menu, o.digit) != wanted.contains(&o.digit)) {
            return Err(not_taken());
        }
        if !menu.on_submit {
            self.press("right").await?;
            // The only question of an ask has its own row to send it. One of several goes on to the next question.
            if let Watched::Gone(look) = self.watch(|menu| menu.on_submit).await? {
                self.took(look);
                return Ok(());
            }
        }
        self.press("enter").await?;
        self.taken().await
    }

    /// The menu on the screen, when it is the one that the person saw.
    fn asked(&self, screen: Screen) -> Result<TerminalQuestion, HubError> {
        match screen {
            Screen::Menu(menu) if menu.seen == self.seen => Ok(menu),
            _ => Err(asks_something_else()),
        }
    }

    async fn press(&self, key: &str) -> Result<(), HubError> {
        let call = self.client.call("terminal.keys", json!({"terminal": self.address, "keys": [key]}));
        let reply = timeout(self.inner.options.probe_timeout, call).await.map_err(|_| HubError::unanswered("The hub did not answer. The key may still arrive."))?;
        reply.map(drop).map_err(HubError::from)
    }

    fn took(&self, look: Look) {
        self.inner.show_look(self.address, look, true);
    }

    /// Waits until the same question's menu shows `ready`. Fails with `conflict` when the question goes first.
    async fn until(&self, ready: impl Fn(&TerminalQuestion) -> bool) -> Result<TerminalQuestion, HubError> {
        match self.watch(ready).await? {
            Watched::Ready(menu) => Ok(menu),
            Watched::Gone(_) => Err(HubError::Failed { kind: "conflict".into(), message: "The terminal asks something else now. Open it to see what it took.".into() }),
        }
    }

    async fn watch(&self, ready: impl Fn(&TerminalQuestion) -> bool) -> Result<Watched, HubError> {
        let mut deadline = Instant::now() + TAKEN_LIMIT;
        let mut has_failed = false;
        let mut gone = None;
        loop {
            let mut late = not_taken();
            match self.inner.look(self.client, self.address).await {
                // A key is out by now, so one failed look says nothing about the answer.
                Err(HubError::Failed { kind, message }) if kind == ErrorKind::NotFound.as_str() => return Err(HubError::Failed { kind, message }),
                Err(_) => {
                    late = HubError::unanswered("The hub did not answer. The terminal may have taken the answer.");
                    // A look that hangs takes the whole wait, so the first one that fails starts it again.
                    if !std::mem::replace(&mut has_failed, true) {
                        deadline = Instant::now() + TAKEN_LIMIT;
                    }
                }
                Ok(look) => match self.asked(look.screen.clone()) {
                    Ok(menu) if ready(&menu) => return Ok(Watched::Ready(menu)),
                    Ok(_) => gone = None,
                    // Long words push the question off the screen before the enter key sends them.
                    Err(_) if is_typed_into(&look.screen) => gone = None,
                    // Twice the same: a screen that is half drawn is no other question. Not its text, which a spinner changes all the time.
                    Err(_) if gone.as_ref() == Some(&look.screen) => return Ok(Watched::Gone(look)),
                    Err(_) => gone = Some(look.screen),
                },
            }
            if Instant::now() > deadline {
                return Err(late);
            }
            sleep(LOOK_AGAIN).await;
        }
    }

    /// Waits until the question is gone. A program that leaves its old menu on the screen has taken the answer when it no longer waits.
    async fn taken(&self) -> Result<(), HubError> {
        match self.watch(|_| false).await {
            Ok(Watched::Gone(look)) => {
                self.took(look);
                Ok(())
            }
            Err(HubError::Failed { kind, message }) if kind == "not_taken" => {
                let terminals = self.inner.terminal_call(self.client, "terminal.list", json!({})).await?;
                let waits = terminals["terminals"].as_array().into_iter().flatten().any(|t| t["address"] == self.address && t["report"]["state"] == "blocked");
                if waits {
                    return Err(HubError::Failed { kind, message });
                }
                // No event tells of a terminal outside a session.
                self.inner.wake.notify_one();
                Ok(())
            }
            Err(error) => Err(error),
            Ok(Watched::Ready(_)) => unreachable!("no menu is ready"),
        }
    }
}

fn is_typed_into(screen: &Screen) -> bool {
    match screen {
        Screen::Menu(menu) => menu.typing,
        Screen::Typing => true,
        Screen::Unreadable | Screen::Quiet => false,
    }
}

/// The digit of the one option with these words.
fn digit_of(menu: &TerminalQuestion, words: &str) -> Result<u8, HubError> {
    let mut found = menu.options.iter().filter(|o| o.words() == words);
    match (found.next(), found.next()) {
        (Some(option), None) => Ok(option.digit),
        _ => Err(asks_something_else()),
    }
}

/// The op and params that carry one answer. None for a terminal's menu, which takes several calls.
pub fn answer_call(answer: &Answer) -> Option<(&'static str, Value)> {
    Some(match answer {
        Answer::Ask { id, options } => ("ask.answer", json!({"id": id, "answer": options})),
        Answer::Permission { session, agent, request, allow } => ("conversation.answer", json!({"session": session, "agent": agent, "request": request, "allow": allow})),
        Answer::Question { session, agent, request, answers } => ("conversation.answer", json!({"session": session, "agent": agent, "request": request, "answers": answers})),
        Answer::Terminal { .. } => return None,
    })
}

/// A link that held this long was a working one: its drop is retried at once instead of after the backoff.
const STABLE: Duration = Duration::from_secs(5);

async fn run(inner: Arc<Inner>, mut failed: Option<String>) {
    let mut failures = 0u32;
    let mut first = failed.is_none();
    loop {
        let (held, reason) = match failed.take() {
            Some(reason) => (false, reason),
            None => {
                inner.set_link(if first { LinkState::Connecting } else { LinkState::Reconnecting });
                first = false;
                let started = Instant::now();
                let (was_connected, reason) = inner.session().await;
                inner.state.lock().unwrap().client = None;
                (was_connected && started.elapsed() >= STABLE, reason)
            }
        };
        // A hub that connects and drops again at once would otherwise retry without pause.
        failures = if held { 0 } else { failures + 1 };
        inner.set_link(LinkState::Offline { reason });
        tokio::select! {
            _ = sleep(inner.backoff(failures)) => {}
            _ = inner.wake.notified() => {}
        }
    }
}

/// Ends with the connection it reads for.
struct NamesTask(tokio::task::JoinHandle<()>);

impl Drop for NamesTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The desktop puts a new terminal in its document a moment after it starts, so a read waits this long, and the parts that come in
/// meanwhile share it.
const ADOPTION: Duration = Duration::from_secs(2);

/// Reads the names once when the hub connects, and again whenever a part shows up or the person comes back.
async fn follow_names(inner: Arc<Inner>) {
    loop {
        inner.read_names().await;
        inner.unnamed.notified().await;
        sleep(ADOPTION).await;
    }
}

/// session.list, machine.list and terminal.list, joined into one snapshot (not yet stamped).
async fn read_all(client: &RpcClient) -> Result<Snapshot, HubError> {
    let (sessions, machines, terminals) = tokio::try_join!(client.call("session.list", json!({})), client.call("machine.list", json!({})), client.call("terminal.list", json!({})))?;
    let bad = |what: &str, e: String| HubError::Failed { kind: "internal".into(), message: format!("bad {what} reply: {e}") };
    let (mut sessions, statuses) = model::decode_sessions(&sessions).map_err(|e| bad("session.list", e))?;
    model::adopt_labelled_terminals(&mut sessions, &terminals);
    let machines = model::merge_machines(&machines, &statuses).map_err(|e| bad("machine.list", e))?;
    let loose_terminals: Vec<LooseTerminal> = model::loose_terminals(&sessions, &terminals);
    Ok(Snapshot { as_of_ms: 0, sessions, machines, loose_terminals, ..Snapshot::default() })
}

#[derive(Debug, PartialEq)]
enum Applied {
    Unchanged,
    Changed,
    /// The event cannot be applied to the rows alone; read everything again.
    Reread,
}

/// One notice of the events stream applied to the snapshot, as docs/ktrl-protocol.md says: an event carries the whole item.
fn apply_notice(snapshot: &mut Snapshot, notice: &Notice, dirty: &mut Dirty) -> Applied {
    match notice.method.as_str() {
        "missed" | "snapshot" => Applied::Reread,
        "event" => apply_event(snapshot, &notice.params["type"], &notice.params["data"], dirty),
        _ => Applied::Unchanged,
    }
}

fn apply_event(snapshot: &mut Snapshot, kind: &Value, data: &Value, dirty: &mut Dirty) -> Applied {
    match kind.as_str().unwrap_or_default() {
        "ask.changed" => {
            dirty.asks = true;
            Applied::Changed
        }
        "notification" => {
            dirty.approvals = true;
            Applied::Changed
        }
        "conversation.changed" => {
            dirty.requests = true;
            Applied::Changed
        }
        "session.created" | "session.updated" => {
            let Ok(mut session) = model::decode_session(data, false) else { return Applied::Reread };
            // A stopped session's row lists no terminals, and only terminal.list says which of them outlived the stop.
            if session.state == "stopped" {
                return Applied::Reread;
            }
            session.stale = snapshot.machines.iter().any(|m| m.name == session.machine && m.stale);
            let position = snapshot.sessions.iter().position(|s| s.id == session.id);
            match (position, model::is_listed(&session.state)) {
                (Some(at), true) => snapshot.sessions[at] = session,
                (None, true) => snapshot.sessions.push(session),
                (Some(at), false) => {
                    snapshot.sessions.remove(at);
                }
                (None, false) => return Applied::Unchanged,
            }
            Applied::Changed
        }
        "session.deleted" => {
            let before = snapshot.sessions.len();
            snapshot.sessions.retain(|s| data["id"].as_str() != Some(s.id.as_str()));
            if snapshot.sessions.len() == before { Applied::Unchanged } else { Applied::Changed }
        }
        "workspace.changed" => {
            let Some(machine) = data["machine"].as_str() else { return Applied::Reread };
            let names = model::decode_workspace_names(data);
            // The event carries all workspaces of its machine, so one that it leaves out is deleted.
            let (old, mut workspaces): (Vec<_>, Vec<_>) = snapshot.workspaces.iter().cloned().partition(|w| w.id.split('/').next() == Some(machine));
            if old.len() == names.len() && names.iter().all(|name| old.contains(name)) {
                return Applied::Unchanged;
            }
            workspaces.extend(names);
            snapshot.workspaces = workspaces;
            Applied::Changed
        }
        // A link change moves a machine's rows between live and cached, which only session.list says.
        "machine.updated" | "machine.removed" => Applied::Reread,
        _ => Applied::Unchanged,
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

#[derive(serde::Serialize, serde::Deserialize)]
struct CacheFile {
    version: u32,
    snapshot: Snapshot,
}

/// None for a missing, unreadable or foreign-version file: a cache is only ever a convenience.
pub fn read_cache(path: &Path) -> Option<Snapshot> {
    let file: CacheFile = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    (file.version == CACHE_VERSION).then_some(file.snapshot)
}

/// Writes through a temporary file, so a crash never leaves half a cache. A failure is ignored: the next snapshot writes again.
pub fn write_cache(path: &Path, snapshot: &Snapshot) {
    let Ok(bytes) = serde_json::to_vec(&CacheFile { version: CACHE_VERSION, snapshot: snapshot.clone() }) else { return };
    let temporary = path.with_extension("tmp");
    if std::fs::write(&temporary, bytes).is_ok() {
        let _ = std::fs::rename(&temporary, path);
    }
}
