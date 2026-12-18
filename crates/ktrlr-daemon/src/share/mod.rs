//! Session sharing, host side: a guest joins one agent conversation of this machine with a one-time code and reads it live. The
//! shares are in memory only, so a restart ends them. The network work (pairing through the code server, the QUIC link to each
//! guest) runs on the `ShareRuntime`, which exists only while a share is pending or live; its tasks report through a channel
//! that the `share-apply` thread reads and applies under the state lock. No op and no state lock waits on the network.

mod gateway;
mod ops;

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ::share::wire::{EndReason, HostMsg, Row, Status};
use ::share::{Code, EndpointConfig, EndpointId, LinkError, ShareEndpoint, ShareRuntime, Task};
use ktrlr_ops::agent::conversation::{ConversationStatus, Item};
use ktrlr_ops::agent::share::{ShareEndReason, ShareEnded, ShareGuest, ShareGuestState, ShareState, ShareView};
use ktrlr_proto::Topic;
use serde_json::json;

use self::gateway::{Guard, GuestLink, Outbox, Report};
pub(crate) use self::ops::share_handlers;
use crate::conversation::ConvKey;
use crate::{Inner, State, lock};

/// How long a code works after the share is made, which is how long the code server keeps it.
pub(crate) const CODE_TTL_MS: u64 = 10 * 60 * 1000;

/// Ended shares that stay listed; the oldest go first.
const KEPT_ENDED: usize = 20;

/// How often the apply thread looks at the timers when no report comes.
const TICK: Duration = Duration::from_secs(1);

/// How long closing the engine waits for the guests' last frames.
const DRAIN: Duration = Duration::from_secs(5);

/// Milliseconds since the Unix epoch, as the share timers read them. Tests put their own clock in `DaemonOptions::share_clock`.
pub type ShareClock = Arc<dyn Fn() -> u64 + Send + Sync>;

pub(crate) fn system_clock() -> ShareClock {
    Arc::new(|| u64::try_from(crate::now_ms()).unwrap_or(0))
}

/// The tokio runtime and the endpoint, alive while a hosted share is pending or live.
pub(crate) struct Engine {
    runtime: ShareRuntime,
    reports: Sender<Report>,
    endpoint: Mutex<Option<Arc<ShareEndpoint>>>,
    binding: tokio::sync::Mutex<()>,
    accepting: Mutex<Option<Task>>,
    /// Creates that wait on the code server. The engine stays while one does, so a create never loses its runtime.
    creating: AtomicUsize,
    guard: Mutex<Option<Guard>>,
    drained: Mutex<Option<tokio::sync::mpsc::Receiver<()>>>,
}

impl Engine {
    fn start(reports: Sender<Report>) -> std::io::Result<Engine> {
        let (guard, drained) = tokio::sync::mpsc::channel(1);
        Ok(Engine {
            runtime: ShareRuntime::start()?,
            reports,
            endpoint: Mutex::new(None),
            binding: tokio::sync::Mutex::new(()),
            accepting: Mutex::new(None),
            creating: AtomicUsize::new(0),
            guard: Mutex::new(Some(guard)),
            drained: Mutex::new(Some(drained)),
        })
    }

    fn guard(&self) -> Option<Guard> {
        lock(&self.guard).clone()
    }

    /// The endpoint, bound on first use. Binding opens sockets and, with a relay, reaches for it in the background: it is not
    /// done on the state lock.
    async fn endpoint(&self, config: &EndpointConfig) -> Result<Arc<ShareEndpoint>, LinkError> {
        let _binding = self.binding.lock().await;
        if let Some(endpoint) = lock(&self.endpoint).clone() {
            return Ok(endpoint);
        }
        let endpoint = Arc::new(ShareEndpoint::bind(config).await?);
        let guard = self.guard().ok_or(LinkError::Closed)?;
        *lock(&self.accepting) = Some(self.runtime.spawn(gateway::accept_loop(endpoint.clone(), self.reports.clone(), guard)));
        *lock(&self.endpoint) = Some(endpoint.clone());
        Ok(endpoint)
    }

    fn forget(&self, endpoint: EndpointId) {
        if let Some(open) = lock(&self.endpoint).as_ref() {
            open.forget(endpoint);
        }
    }

    /// Ends the accept loop, waits for the guests' tasks to send their last frames, and closes the endpoint. Only off the state lock.
    fn close(&self) {
        drop(lock(&self.guard).take());
        if let Some(accepting) = lock(&self.accepting).take() {
            accepting.abort();
        }
        let mut drained = lock(&self.drained).take();
        let endpoint = lock(&self.endpoint).take();
        self.runtime.block_on(async {
            if let Some(drained) = drained.as_mut() {
                let _ = tokio::time::timeout(DRAIN, async { while drained.recv().await.is_some() {} }).await;
            }
            // The tasks that held the endpoint were aborted a moment ago and drop it at their next poll.
            tokio::task::yield_now().await;
            if let Some(endpoint) = endpoint.and_then(Arc::into_inner) {
                let _ = tokio::time::timeout(Duration::from_secs(1), endpoint.close()).await;
            }
        });
    }
}

/// Counts a create as in flight until it is dropped.
struct Creating(Arc<Engine>);

impl Drop for Creating {
    fn drop(&mut self) {
        self.0.creating.fetch_sub(1, Ordering::SeqCst);
        let _ = self.0.reports.send(Report::Check);
    }
}

struct Peer {
    endpoint: EndpointId,
    name: String,
    words: [String; 2],
}

struct Guest {
    id: u8,
    name: String,
    endpoint: EndpointId,
    words: [String; 2],
    state: ShareGuestState,
    out: Option<Outbox>,
    /// Entries that were already there when the guest was let in, for a share that hides its history: their updates stay hidden too.
    hidden: HashSet<String>,
}

struct Hosted {
    id: String,
    session: String,
    agent: String,
    /// The agent's program (`claude`), as the conversation view names it.
    program: String,
    created_at: u64,
    ends_at: Option<u64>,
    history: bool,
    code: Option<Code>,
    /// When a share nobody paired with ends as expired.
    unpaired_until: Option<u64>,
    pairing: Option<Task>,
    peers: Vec<Peer>,
    guests: Vec<Guest>,
    next_guest: u8,
    working: bool,
    ended: Option<(ShareEndReason, u64)>,
}

impl Hosted {
    fn is_for(&self, key: &ConvKey) -> bool {
        self.ended.is_none() && self.session == key.session() && self.agent == key.agent()
    }

    fn state(&self) -> ShareState {
        if self.ended.is_some() {
            ShareState::Ended
        } else if self.guests.iter().any(|g| matches!(g.state, ShareGuestState::Allowed | ShareGuestState::Lost)) {
            ShareState::Live
        } else {
            ShareState::Pending
        }
    }

    fn view(&self) -> ShareView {
        ShareView {
            id: self.id.clone(),
            machine: sessions::LOCAL_MACHINE.to_owned(),
            session: self.session.clone(),
            agent: self.agent.clone(),
            state: self.state(),
            code: self.code.as_ref().map(ToString::to_string),
            link: self.code.as_ref().map(Code::link),
            code_expires_at: self.code.as_ref().and(self.unpaired_until),
            ends_at: self.ends_at,
            history: self.history,
            created_at: self.created_at,
            guests: self.guests.iter().map(|g| ShareGuest { id: g.id, name: g.name.clone(), state: g.state, words: g.words.clone() }).collect(),
            ended: self.ended.map(|(reason, at)| ShareEnded { reason, at }),
        }
    }

    fn rows_for(&self, guest: &Guest, items: &[Item]) -> Vec<Row> {
        items.iter().filter(|item| !guest.hidden.contains(&item.id)).map(gateway::row_of).collect()
    }
}

fn wire_reason(reason: ShareEndReason) -> EndReason {
    match reason {
        ShareEndReason::Stopped => EndReason::Stopped,
        ShareEndReason::Expired => EndReason::Expired,
        ShareEndReason::ConversationClosed => EndReason::ConversationClosed,
        ShareEndReason::SharingOff => EndReason::SharingOff,
        ShareEndReason::HostShutdown => EndReason::HostShutdown,
    }
}

fn working(status: ConversationStatus) -> bool {
    matches!(status, ConversationStatus::Working | ConversationStatus::Starting | ConversationStatus::Blocked)
}

pub(crate) struct Shares {
    now: ShareClock,
    reports: Option<Sender<Report>>,
    engine: Option<Arc<Engine>>,
    hosted: BTreeMap<String, Hosted>,
}

impl Default for Shares {
    fn default() -> Self {
        Shares::new(None)
    }
}

impl Shares {
    pub(crate) fn new(clock: Option<ShareClock>) -> Shares {
        Shares { now: clock.unwrap_or_else(system_clock), reports: None, engine: None, hosted: BTreeMap::new() }
    }

    pub(crate) fn now(&self) -> u64 {
        (self.now)()
    }

    pub(crate) fn engine_open(&self) -> bool {
        self.engine.is_some()
    }

    fn active(&self) -> impl Iterator<Item = &Hosted> {
        self.hosted.values().filter(|h| h.ended.is_none())
    }

    fn idle(&self) -> bool {
        self.engine.as_ref().is_some_and(|engine| engine.creating.load(Ordering::SeqCst) == 0) && self.active().next().is_none()
    }

    /// The engine, started if no share has one. The caller is counted as creating until the guard drops.
    fn engine_for_create(&mut self) -> Result<(Arc<Engine>, Creating), ktrlr_proto::RpcError> {
        let reports = self.reports.clone().ok_or_else(|| ktrlr_proto::RpcError::new(ktrlr_proto::ErrorKind::Unavailable, "the daemon is stopping"))?;
        if self.engine.is_none() {
            let engine = Engine::start(reports).map_err(|e| ktrlr_proto::RpcError::new(ktrlr_proto::ErrorKind::Unavailable, format!("cannot start sharing: {e}")))?;
            self.engine = Some(Arc::new(engine));
        }
        let engine = self.engine.clone().expect("the engine was just made");
        engine.creating.fetch_add(1, Ordering::SeqCst);
        Ok((engine.clone(), Creating(engine)))
    }

    pub(crate) fn view(&self, id: &str) -> Option<ShareView> {
        self.hosted.get(id).map(Hosted::view)
    }

    /// Every share, newest first.
    pub(crate) fn views(&self) -> Vec<ShareView> {
        let mut shares: Vec<&Hosted> = self.hosted.values().collect();
        shares.sort_by(|a, b| (b.created_at, &b.id).cmp(&(a.created_at, &a.id)));
        shares.into_iter().map(Hosted::view).collect()
    }

    /// A conversation entry changed or arrived: every allowed guest of its share gets the row.
    pub(crate) fn item(&mut self, key: &ConvKey, item: &Item) {
        if self.hosted.is_empty() {
            return;
        }
        let row = gateway::row_of(item);
        for share in self.hosted.values().filter(|h| h.is_for(key)) {
            for guest in share.guests.iter().filter(|g| g.state == ShareGuestState::Allowed && !g.hidden.contains(&item.id)) {
                if let Some(out) = &guest.out {
                    out.push(HostMsg::Row { row: row.clone() });
                }
            }
        }
    }

    /// The agent's record replaced the whole conversation: every allowed guest gets it again.
    pub(crate) fn restarted(&mut self, key: &ConvKey, items: &[Item], status: ConversationStatus) {
        if self.hosted.is_empty() {
            return;
        }
        for share in self.hosted.values_mut().filter(|h| h.is_for(key)) {
            share.working = working(status);
            for guest in share.guests.iter().filter(|g| g.state == ShareGuestState::Allowed) {
                if let Some(out) = &guest.out {
                    out.push(HostMsg::Snapshot { rows: share.rows_for(guest, items), status: Status { working: share.working } });
                }
            }
        }
    }

    pub(crate) fn status(&mut self, key: &ConvKey, status: ConversationStatus) {
        let now_working = working(status);
        for share in self.hosted.values_mut().filter(|h| h.is_for(key) && h.working != now_working) {
            share.working = now_working;
            for guest in share.guests.iter().filter(|g| g.state == ShareGuestState::Allowed) {
                if let Some(out) = &guest.out {
                    out.push(HostMsg::Status { status: Status { working: now_working } });
                }
            }
        }
    }

    /// Ends a share: its guests hear why, their endpoint ids are forgotten, and its pairing stops. Answers the ids that changed.
    fn end(&mut self, id: &str, reason: ShareEndReason) -> Vec<String> {
        let at = self.now();
        let Some(share) = self.hosted.get_mut(id).filter(|h| h.ended.is_none()) else { return Vec::new() };
        share.ended = Some((reason, at));
        share.code = None;
        share.unpaired_until = None;
        if let Some(pairing) = share.pairing.take() {
            pairing.abort();
        }
        let engine = self.engine.clone();
        let forget = |endpoint: EndpointId| {
            if let Some(engine) = &engine {
                engine.forget(endpoint);
            }
        };
        for peer in share.peers.drain(..) {
            forget(peer.endpoint);
        }
        for guest in &mut share.guests {
            forget(guest.endpoint);
            if let Some(out) = &mut guest.out {
                out.finish(Some(HostMsg::Ended { reason: wire_reason(reason), at }));
            }
            guest.out = None;
        }
        self.prune_ended();
        vec![id.to_owned()]
    }

    fn prune_ended(&mut self) {
        let mut ended: Vec<(u64, String)> = self.hosted.values().filter_map(|h| h.ended.map(|(_, at)| (at, h.id.clone()))).collect();
        if ended.len() <= KEPT_ENDED {
            return;
        }
        ended.sort();
        for (_, id) in ended.drain(..ended.len() - KEPT_ENDED) {
            self.hosted.remove(&id);
        }
    }

    fn end_all(&mut self, reason: ShareEndReason) -> Vec<String> {
        let ids: Vec<String> = self.active().map(|h| h.id.clone()).collect();
        ids.iter().flat_map(|id| self.end(id, reason)).collect()
    }

    fn end_for(&mut self, session: &str, agent: Option<&str>, reason: ShareEndReason) -> Vec<String> {
        let ids: Vec<String> = self.active().filter(|h| h.session == session && agent.is_none_or(|agent| h.agent == agent)).map(|h| h.id.clone()).collect();
        ids.iter().flat_map(|id| self.end(id, reason)).collect()
    }

    /// Ends the shares whose time came: one past its `ends_at`, and one whose code nobody used in ten minutes.
    fn expire(&mut self) -> Vec<String> {
        let now = self.now();
        let due: Vec<String> = self.active().filter(|h| h.ends_at.is_some_and(|at| now >= at) || h.unpaired_until.is_some_and(|at| now >= at)).map(|h| h.id.clone()).collect();
        due.iter().flat_map(|id| self.end(id, ShareEndReason::Expired)).collect()
    }

    /// Applies what a network task reported. Answers the ids of the shares that changed.
    fn apply(&mut self, report: Report) -> Vec<String> {
        match report {
            Report::Paired { share, endpoint, name, words } => {
                let Some(hosted) = self.hosted.get_mut(&share).filter(|h| h.ended.is_none()) else {
                    self.engine.iter().for_each(|engine| engine.forget(endpoint));
                    return Vec::new();
                };
                hosted.code = None;
                hosted.unpaired_until = None;
                hosted.pairing = None;
                hosted.peers.push(Peer { endpoint, name, words });
                vec![share]
            }
            Report::PairFailed { share, why } => {
                tracing::info!(share = %share, "a pairing ended without a guest: {why}");
                let Some(hosted) = self.hosted.get_mut(&share).filter(|h| h.ended.is_none() && h.code.is_some()) else { return Vec::new() };
                hosted.code = None;
                hosted.pairing = None;
                vec![share]
            }
            Report::Hello { endpoint, link } => self.hello(endpoint, link),
            Report::Guest { share, guest, msg } => self.guest_message(&share, guest, msg),
            Report::LinkEnded { share, guest, broke } => {
                let Some(guest) = self.guest_mut(&share, guest) else { return Vec::new() };
                if broke {
                    tracing::info!(share = %share, guest = guest.id, "a guest's link ended on a frame the protocol does not allow");
                }
                guest.out = None;
                if matches!(guest.state, ShareGuestState::Requesting | ShareGuestState::Allowed) {
                    guest.state = ShareGuestState::Lost;
                    return vec![share];
                }
                Vec::new()
            }
            Report::Resync { .. } | Report::Check => Vec::new(),
        }
    }

    /// A guest that fell behind gets the conversation as it is now in place of the frames it missed.
    fn resync(&self, share: &str, guest: u8, items: &[Item], status: ConversationStatus) {
        let Some(hosted) = self.hosted.get(share) else { return };
        let Some(guest) = hosted.guests.iter().find(|g| g.id == guest && g.state == ShareGuestState::Allowed) else { return };
        if let Some(out) = &guest.out {
            out.push(HostMsg::Snapshot { rows: hosted.rows_for(guest, items), status: Status { working: working(status) } });
        }
    }

    fn guest_mut(&mut self, share: &str, guest: u8) -> Option<&mut Guest> {
        self.hosted.get_mut(share)?.guests.iter_mut().find(|g| g.id == guest)
    }

    fn hello(&mut self, endpoint: EndpointId, link: GuestLink) -> Vec<String> {
        let (Some(engine), Some(guard)) = (self.engine.clone(), self.engine.as_ref().and_then(|e| e.guard())) else {
            link.close("the host is not sharing");
            return Vec::new();
        };
        let Some(hosted) = self.hosted.values_mut().find(|h| h.ended.is_none() && h.peers.iter().any(|p| p.endpoint == endpoint)) else {
            link.close("not invited");
            return Vec::new();
        };
        let at = hosted.peers.iter().position(|p| p.endpoint == endpoint).expect("the peer was just found");
        let peer = hosted.peers.remove(at);
        hosted.next_guest += 1;
        let id = hosted.next_guest;
        let out = gateway::serve(&engine.runtime, &hosted.id, id, link, engine.reports.clone(), guard);
        hosted.guests.push(Guest { id, name: peer.name, endpoint, words: peer.words, state: ShareGuestState::Requesting, out: Some(out), hidden: HashSet::new() });
        vec![hosted.id.clone()]
    }

    /// What a guest may say. Hello is only the first frame, and a proposal is read and dropped: this slice has no path from a
    /// guest to the conversation, and this function, which sees no state beyond the shares, has none to give.
    fn guest_message(&mut self, share: &str, guest: u8, msg: ::share::wire::GuestMsg) -> Vec<String> {
        use ::share::wire::GuestMsg;
        let Some(found) = self.guest_mut(share, guest) else { return Vec::new() };
        if !matches!(found.state, ShareGuestState::Requesting | ShareGuestState::Allowed) {
            return Vec::new();
        }
        let verdict = match (&msg, msg.validate()) {
            (_, Err(_)) | (GuestMsg::Hello { .. }, _) => Err(()),
            (GuestMsg::Propose { .. } | GuestMsg::Withdraw { .. }, Ok(())) => return Vec::new(),
            (GuestMsg::Leave, Ok(())) => Ok(()),
        };
        found.state = if verdict.is_ok() { ShareGuestState::Left } else { ShareGuestState::Lost };
        let endpoint = found.endpoint;
        if let Some(out) = &mut found.out {
            out.finish(None);
        }
        found.out = None;
        if let Some(engine) = &self.engine {
            engine.forget(endpoint);
        }
        vec![share.to_owned()]
    }
}

fn publish_all(state: &mut State, ids: impl IntoIterator<Item = String>) {
    let mut seen = HashSet::new();
    for id in ids.into_iter().filter(|id| seen.insert(id.clone())) {
        if let Some(view) = state.shares.view(&id) {
            state.hub.publish(Topic::Shares, "share.changed", json!({ "machine": sessions::LOCAL_MACHINE, "share": view }));
        }
    }
}

/// The share ids' changes as events, and a look at whether the engine is still needed.
fn changed(state: &mut State, ids: Vec<String>) {
    publish_all(state, ids);
    if let Some(reports) = &state.shares.reports {
        let _ = reports.send(Report::Check);
    }
}

/// A session was deleted: its shares end.
pub(crate) fn session_deleted(state: &mut State, session: &str) {
    let ids = state.shares.end_for(session, None, ShareEndReason::ConversationClosed);
    changed(state, ids);
}

/// An agent's conversation was closed: its shares end.
pub(crate) fn conversation_closed(state: &mut State, key: Option<&ConvKey>) {
    let Some(key) = key else { return };
    let ids = state.shares.end_for(key.session(), Some(key.agent()), ShareEndReason::ConversationClosed);
    changed(state, ids);
}

/// Sharing was turned off: every hosted share ends. Also run when the daemon.json watcher applies a change.
pub(crate) fn config_changed(inner: &Arc<Inner>) {
    if lock(&inner.config).share.enabled {
        return;
    }
    let mut state = inner.state();
    let ids = state.shares.end_all(ShareEndReason::SharingOff);
    changed(&mut state, ids);
}

/// Runs the timers as of the share clock.
pub(crate) fn tick(inner: &Arc<Inner>) {
    let mut state = inner.state();
    let ids = state.shares.expire();
    changed(&mut state, ids);
}

/// The daemon stops: every share ends and its guests hear it, and the engine closes.
pub(crate) fn shutdown(inner: &Arc<Inner>) {
    let engine = {
        let mut state = inner.state();
        let ids = state.shares.end_all(ShareEndReason::HostShutdown);
        publish_all(&mut state, ids);
        state.shares.engine.take()
    };
    if let Some(engine) = engine {
        engine.close();
    }
}

/// Starts the thread that applies what the network tasks report and runs the timers.
pub(crate) fn start(inner: &Arc<Inner>) {
    let (tx, rx) = mpsc::channel();
    inner.state().shares.reports = Some(tx);
    let reach = Arc::downgrade(inner);
    let spawned = std::thread::Builder::new().name("share-apply".into()).spawn(move || {
        loop {
            let report = rx.recv_timeout(TICK);
            let Some(inner) = reach.upgrade() else { return };
            if inner.stopping.load(Ordering::SeqCst) {
                return;
            }
            match report {
                Ok(report) => apply(&inner, report),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            tick(&inner);
            release_idle_engine(&inner);
        }
    });
    if let Err(e) = spawned {
        tracing::warn!("cannot start the share thread: {e}");
    }
}

fn apply(inner: &Arc<Inner>, report: Report) {
    let mut state = inner.state();
    if let Report::Resync { share, guest } = report {
        let key = state.shares.hosted.get(&share).map(|h| ConvKey::new(&h.session, &h.agent));
        if let Some((items, status)) = key.and_then(|key| crate::conversation::items_and_status(&state, &key)) {
            state.shares.resync(&share, guest, &items, status);
        }
        return;
    }
    let ids = state.shares.apply(report);
    publish_all(&mut state, ids);
}

/// Closes the engine once no share is pending or live and no create waits on the code server.
fn release_idle_engine(inner: &Arc<Inner>) {
    let engine = {
        let mut state = inner.state();
        if state.shares.idle() { state.shares.engine.take() } else { None }
    };
    if let Some(engine) = engine {
        engine.close();
    }
}
