//! Other machines, from this daemon's side (remote-machines design, slice 1).
//!
//! herdr-core owns the list of machines (`hc machine ls`); this daemon keeps
//! only per-machine link state, keyed by core's name. Each non-temporary
//! machine gets a link thread (`link`) that opens two relays to the machine's
//! `ktrl daemon stdio`, a call stream and an events stream, and beside them one
//! for the calls that end something (`ends`), and reports the
//! link's state as `machine.updated` events. The ops here wrap `hc machine`
//! and run the long steps as runs.
//!
//! A daemon serves only its own data. This daemon never relays what another
//! machine's daemon reaches through links of its own.

pub(crate) mod catalog;
mod conn;
pub(crate) mod drive_route;
mod ends;
pub(crate) mod inputs;
pub(crate) mod install;
mod link;
pub(crate) mod memory_route;
mod older_agents;
pub(crate) mod owner;
mod plugin_route;
pub(crate) mod qualify;
mod queue;
mod relay;
mod remote;
mod route;
mod session_wait;
mod ssh_agent;
mod surfaces;
mod tasks;
mod workspace_route;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ktrlr_kernel::Timestamp;
use ktrlr_ops::core::machines::{
    LOCAL, LinkState, MachineAdd, MachineAddIn, MachineAddOut, MachineConnect, MachineConnectIn, MachineConnectOut, MachineList, MachineListOut, MachineOwner, MachineRemove, MachineRemoveIn,
    MachineRemoveOut, MachineRename, MachineRenameIn, MachineRenameOut, MachineSurface, MachineSurfaceIn, MachineSurfaceOut, MachineUpdate, MachineUpdateIn, MachineUpdateOut, MachineView,
    MachineWhich, MachineWhichIn, MachineWhichOut, Skew,
};
use ktrlr_proto::{ErrorKind, RpcError, Topic};
use runs::Links;
use serde_json::Value;

use catalog::{CHANGE_TIMEOUT, CoreMachine, hc_error, host_of, transport_argv};
pub use catalog::{HcMachines, HcOutput, MachineCatalog};
pub(crate) use catalog::{capture_command_capped, capture_command_group, forward_argv};
use conn::Conn;
pub(crate) use drive_route::send_comments as drive_send_comments;
pub use install::{CoreInstaller, GithubReleases, Installer, ReleaseSource};
use link::{Progress, Wake};
pub(crate) use remote::remote_snapshots;

/// A linked machine's session name, from the hub's copy of its sessions.
pub(crate) fn cached_session_name(state: &crate::State, machine: &str, id: &str) -> Option<String> {
    let (_, rows) = remote::cached_sessions(state, machine)?;
    rows.into_iter().find(|row| row["id"].as_str() == Some(id)).and_then(|row| row["name"].as_str().map(str::to_owned))
}
pub(crate) use route::{Routed, forward, route};
pub(crate) use session_wait::wait as session_wait;

use crate::config::Config;
use crate::run_service::{RunHandle, RunSpec, start};
use crate::session_runs::{cancelled, in_step};
use crate::{Inner, Router, State, lock};

const ADD_KIND: &str = "machine.add";
const UPDATE_KIND: &str = "machine.update";
/// How often the hub reads core's list again, so an `hc machine add` from a terminal is noticed.
const CATALOG_INTERVAL: Duration = Duration::from_secs(30);
/// How long `stop` waits for link threads to end.
const STOP_WAIT: Duration = Duration::from_secs(2);

/// What the daemon keeps for one machine of core's list.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Entry {
    pub target: Option<String>,
    /// `target` is core's `--via` transport command.
    pub via: bool,
    pub core_state: Option<String>,
    pub core_version: Option<String>,
    /// The herdr-core session core reaches on the machine (None: its default).
    pub core_session: Option<String>,
    pub link: LinkState,
    pub version: Option<String>,
    pub machine_id: Option<String>,
    /// The hash of the machine's surface, from its last hello.
    pub surface: Option<String>,
    /// Who updates the machine's ktrl, and its app's channel, from its last hello.
    pub owner: ktrlr_proto::Owner,
    pub channel: Option<String>,
    pub last_seen: Option<Timestamp>,
    pub error: Option<String>,
    pub warning: Option<String>,
}

#[derive(Default)]
pub(crate) struct LinkTable {
    pub entries: BTreeMap<String, Entry>,
    /// Core's list has been read in this daemon run, so a machine without an entry is gone.
    pub listed: bool,
    /// Why the newest read of core's list failed; None when it worked.
    pub core_error: Option<String>,
    /// The newest seq of each remote machine's own event counter.
    pub seqs: BTreeMap<String, u64>,
}

/// The machine ids this hub has seen, by machine name. A name that starts to answer with another id is a different machine.
pub(crate) struct Peers {
    path: PathBuf,
    ids: Mutex<BTreeMap<String, String>>,
}

impl Peers {
    fn open(path: PathBuf) -> Self {
        let ids = std::fs::read_to_string(&path).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
        Peers { path, ids: Mutex::new(ids) }
    }

    pub(crate) fn get(&self, name: &str) -> Option<String> {
        lock(&self.ids).get(name).cloned()
    }

    pub(crate) fn set(&self, name: &str, id: &str) {
        let mut ids = lock(&self.ids);
        if ids.get(name).is_some_and(|known| known == id) {
            return;
        }
        ids.insert(name.to_owned(), id.to_owned());
        self.save(&ids);
    }

    fn remove(&self, name: &str) {
        let mut ids = lock(&self.ids);
        if ids.remove(name).is_some() {
            self.save(&ids);
        }
    }

    fn rename(&self, from: &str, to: &str) {
        let mut ids = lock(&self.ids);
        if let Some(id) = ids.remove(from) {
            ids.insert(to.to_owned(), id);
            self.save(&ids);
        }
    }

    fn save(&self, ids: &BTreeMap<String, String>) {
        let written = serde_json::to_vec_pretty(ids).map_err(std::io::Error::other).and_then(|bytes| crate::paths::write_atomic(&self.path, bytes));
        if let Err(e) = written {
            tracing::warn!(error = %e, path = %self.path.display(), "cannot save the machine ids");
        }
    }
}

/// This daemon's own id: made once, kept in its data home.
fn own_machine_id(data_home: &Path) -> std::io::Result<String> {
    let path = data_home.join("machine_id");
    if let Ok(text) = std::fs::read_to_string(&path) {
        let id = text.trim();
        if !id.is_empty() {
            return Ok(id.to_owned());
        }
    }
    let id = format!("m-{}", sessions::random_chars(16));
    std::fs::write(&path, format!("{id}\n"))?;
    Ok(id)
}

struct Worker {
    wake: Arc<Wake>,
    progress: Arc<Progress>,
    argv_in_use: Arc<Mutex<Option<Vec<String>>>>,
    handle: Option<JoinHandle<()>>,
}

pub(crate) struct Hub {
    catalog: Option<Arc<dyn MachineCatalog>>,
    installer: Option<Arc<dyn Installer>>,
    pub(crate) machine_id: String,
    pub(crate) peers: Peers,
    pub(crate) surfaces: surfaces::Surfaces,
    /// Whether an installed app on this machine owns this daemon.
    pub(crate) owner: owner::OwnerRecord,
    workers: Mutex<BTreeMap<String, Worker>>,
    /// The call stream of each machine whose link is up.
    conns: Mutex<BTreeMap<String, Arc<Conn>>>,
    /// The connection for ends of each machine that has one open (`ends`).
    ends: Mutex<BTreeMap<String, Arc<Conn>>>,
    /// Reading core's list and starting or stopping links happen one at a time.
    sync_lock: Mutex<()>,
    /// Core's list has been read once, so the entries are the machines and not an empty table that has not been filled yet.
    first_sync: (Mutex<bool>, Condvar),
    manager: Arc<Wake>,
}

impl Hub {
    pub(crate) fn catalog(&self) -> Option<Arc<dyn MachineCatalog>> {
        self.catalog.clone()
    }

    pub(crate) fn open(data_home: &Path, catalog: Option<Arc<dyn MachineCatalog>>, installer: Option<Arc<dyn Installer>>) -> std::io::Result<Hub> {
        let installer = installer.or_else(|| catalog.clone().map(|c| Arc::new(CoreInstaller::new(c, Arc::new(GithubReleases))) as Arc<dyn Installer>));
        Ok(Hub {
            catalog,
            installer,
            machine_id: own_machine_id(data_home)?,
            peers: Peers::open(data_home.join("machine-peers.json")),
            surfaces: surfaces::Surfaces::open(data_home.join("machine-surfaces")),
            owner: owner::OwnerRecord::open(data_home),
            workers: Mutex::default(),
            conns: Mutex::default(),
            ends: Mutex::default(),
            sync_lock: Mutex::new(()),
            first_sync: (Mutex::new(false), Condvar::new()),
            manager: Arc::new(Wake::default()),
        })
    }

    /// Waits until core's list has been read once, at most `max`. A daemon that has just started knows no machines before that.
    pub(crate) fn await_first_sync(&self, max: Duration) {
        let (done, changed) = &self.first_sync;
        let held = lock(done);
        let _ = changed.wait_timeout_while(held, max, |done| !*done);
    }

    fn first_sync_done(&self) {
        let (done, changed) = &self.first_sync;
        *lock(done) = true;
        changed.notify_all();
    }

    /// The call stream to `name`, while its link is up.
    pub(crate) fn conn(&self, name: &str) -> Option<Arc<Conn>> {
        lock(&self.conns).get(name).cloned()
    }

    fn conn_for_ends(&self, name: &str) -> Option<Arc<Conn>> {
        lock(&self.ends).get(name).cloned()
    }

    fn progress(&self, name: &str) -> Option<Arc<Progress>> {
        lock(&self.workers).get(name).map(|w| Arc::clone(&w.progress))
    }

    /// Ends every link thread and waits a little for them.
    pub(crate) fn stop(&self) {
        self.manager.stop();
        let mut handles = Vec::new();
        for worker in lock(&self.workers).values_mut() {
            worker.wake.stop();
            handles.extend(worker.handle.take());
        }
        let until = Instant::now() + STOP_WAIT;
        while handles.iter().any(|h| !h.is_finished()) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        self.manager.stop();
        for worker in lock(&self.workers).values() {
            worker.wake.stop();
        }
    }
}

/// The command that reaches a machine: the daemon.json override, else the way core reaches it.
pub(crate) fn effective_argv(config: &Config, name: &str, entry: Option<&Entry>) -> Option<Vec<String>> {
    config.machines.get(name).and_then(|m| m.argv.clone()).or_else(|| entry.and_then(|e| e.target.as_deref().map(|t| transport_argv(t, e.via))))
}

fn has_argv_override(inner: &Inner, name: &str) -> bool {
    lock(&inner.config).machines.get(name).is_some_and(|m| m.argv.is_some())
}

/// The ssh target core reaches `name` at, for a forward from this computer. A `--via` machine has none.
pub(crate) fn ssh_target(inner: &Inner, name: &str) -> Result<String, RpcError> {
    inner.machines.await_first_sync(Duration::from_secs(3));
    let entry = inner.state().links.entries.get(name).cloned().ok_or_else(|| route::not_linked(name))?;
    if entry.via {
        return Err(RpcError::new(ErrorKind::Invalid, format!("{name} is reached with a command, not ssh, so its ports cannot be forwarded"))
            .hint("add the machine with `hc machine add <user@host>` to reach it over ssh"));
    }
    entry.target.ok_or_else(|| RpcError::new(ErrorKind::Unavailable, format!("core has no ssh target for {name} yet")).hint(format!("ktrl machine connect {name} retries now")))
}

pub(crate) fn view(name: &str, entry: &Entry) -> MachineView {
    // Core knows a login is needed before ssh says so; a link that is only offline then shows the cause.
    let link = if entry.link == LinkState::Offline && entry.core_state.as_deref() == Some("needs_login") { LinkState::NeedsLogin } else { entry.link };
    MachineView {
        name: name.to_owned(),
        target: entry.target.clone(),
        link,
        core_state: entry.core_state.clone(),
        version: entry.version.clone(),
        core_version: entry.core_version.clone(),
        machine_id: entry.machine_id.clone(),
        last_seen: entry.last_seen,
        error: entry.error.clone(),
        warning: [session_warning(name, entry), entry.warning.clone()].into_iter().flatten().reduce(|a, b| format!("{a}; {b}")),
        // Its app updates it, so machine.update never would.
        outdated: entry.owner == ktrlr_proto::Owner::Ktrl && outdated(link, entry.version.as_deref()),
        surface: entry.surface.clone(),
        skew: entry.version.as_deref().and_then(skew),
        owner: owner_of(entry.owner),
        channel: entry.channel.clone(),
    }
}

fn skew(version: &str) -> Option<Skew> {
    Some(match ktrlr_proto::version::order(version, env!("CARGO_PKG_VERSION"))? {
        std::cmp::Ordering::Less => Skew::Older,
        std::cmp::Ordering::Equal => Skew::Same,
        std::cmp::Ordering::Greater => Skew::Newer,
    })
}

/// Only an older ktrl needs this daemon's: a newer one stays, since installing this daemon's would downgrade it
/// (design doc 2026-12-09-daemon-compatibility, section 6). A version that does not read as one (a dev build) counts
/// as older whenever it differs.
fn outdated(link: LinkState, version: Option<&str>) -> bool {
    match link {
        LinkState::Incompatible | LinkState::NotInstalled => true,
        LinkState::Connected => version.is_some_and(|v| match skew(v) {
            Some(skew) => skew == Skew::Older,
            None => v != env!("CARGO_PKG_VERSION"),
        }),
        _ => false,
    }
}

/// Core reaches the machine in another herdr-core session than the one ktrl uses there:
/// the hub's core then cannot see the terminals of that machine's sessions.
fn session_warning(name: &str, entry: &Entry) -> Option<String> {
    let session = entry.core_session.as_deref();
    (session != Some(core_client::pin::SESSION)).then(|| {
        format!(
            "core reaches {name} in herdr-core session {}, but ktrl there runs its terminals in {}: run `ktrl machine update {name}` to fix it",
            session.unwrap_or("default"),
            core_client::pin::SESSION
        )
    })
}

fn owner_of(owner: ktrlr_proto::Owner) -> MachineOwner {
    match owner {
        ktrlr_proto::Owner::App => MachineOwner::App,
        ktrlr_proto::Owner::Ktrl => MachineOwner::Ktrl,
    }
}

fn local_view(inner: &Inner) -> MachineView {
    let (owner, channel) = inner.machines.owner.owner();
    MachineView {
        name: LOCAL.to_owned(),
        target: None,
        link: LinkState::Connected,
        core_state: None,
        version: Some(env!("CARGO_PKG_VERSION").to_owned()),
        core_version: None,
        machine_id: Some(inner.machines.machine_id.clone()),
        last_seen: None,
        error: None,
        warning: None,
        outdated: false,
        surface: Some(crate::surface::own().hash.clone()),
        skew: Some(Skew::Same),
        owner: owner_of(owner),
        channel,
    }
}

/// The other machines as `machine.list` has them, for the events snapshot.
pub(crate) fn snapshot(state: &State) -> Result<Vec<Value>, RpcError> {
    state.links.entries.iter().map(|(name, entry)| serde_json::to_value(view(name, entry)).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))).collect()
}

/// Applies `change` to the machine's entry and announces `machine.updated` when something a client shows changed.
/// `last_seen` alone does not count: it moves with every heartbeat.
pub(crate) fn change(state: &mut State, name: &str, change: impl FnOnce(&mut Entry)) {
    let Some(entry) = state.links.entries.get_mut(name) else { return };
    let before = entry.clone();
    change(entry);
    let mut same = before;
    same.last_seen = entry.last_seen;
    if same != *entry {
        let data = serde_json::to_value(view(name, entry)).expect("a machine view is JSON");
        state.hub.publish(Topic::Machines, "machine.updated", data);
    }
}

pub(crate) fn update(inner: &Inner, name: &str, apply: impl FnOnce(&mut Entry)) {
    change(&mut inner.state(), name, apply);
}

/// Reads core's list and makes the entries and link threads match it.
pub(crate) fn sync(inner: &Arc<Inner>) -> Result<Vec<CoreMachine>, RpcError> {
    let _one_at_a_time = lock(&inner.machines.sync_lock);
    sync_locked(inner, None)
}

/// `sync` for a caller that holds `sync_lock`. `renamed` is the old and the new name of a machine that core just renamed: what is
/// kept about it moves in the step that drops the old name, so that no event of the old link comes between.
fn sync_locked(inner: &Arc<Inner>, renamed: Option<(&str, &str)>) -> Result<Vec<CoreMachine>, RpcError> {
    let hub = &inner.machines;
    let Some(catalog) = &hub.catalog else { return Ok(Vec::new()) };
    let listed = catalog::list(catalog.as_ref());
    let machines = match listed {
        Ok(machines) => machines,
        Err(e) => {
            let mut state = inner.state();
            state.links.core_error = Some(e.message.clone());
            if let Some((from, to)) = renamed {
                move_kept(&mut state, from, to);
            }
            return Err(e);
        }
    };

    let gone: Vec<String> = {
        let mut state = inner.state();
        state.links.core_error = None;
        state.links.listed = true;
        for m in &machines {
            if !state.links.entries.contains_key(&m.name) {
                let mut entry = Entry::new(m.target.clone(), m.via);
                // Known from an earlier link, so clients can name the machine while it is offline.
                entry.machine_id = inner.machines.peers.get(&m.name);
                state.links.entries.insert(m.name.clone(), entry);
                let data = serde_json::to_value(view(&m.name, &state.links.entries[&m.name])).expect("a machine view is JSON");
                state.hub.publish(Topic::Machines, "machine.updated", data);
            }
            change(&mut state, &m.name, |entry| {
                entry.target = m.target.clone();
                entry.via = m.via;
                entry.core_state = m.state.clone();
                entry.core_version = m.version.clone();
                entry.core_session = m.session.clone();
            });
        }
        if let Some((from, to)) = renamed {
            move_kept(&mut state, from, to);
        }
        // A machine core no longer lists has no cache either, also one removed while this daemon was down.
        for cached in state.sessions.snapshot_machines().unwrap_or_default() {
            if !machines.iter().any(|m| m.name == cached) {
                if let Err(e) = state.sessions.drop_snapshots(&cached) {
                    tracing::error!(machine = %cached, error = %e, "cannot drop the cache of a removed machine");
                }
            }
        }
        let gone: Vec<String> = state.links.entries.keys().filter(|name| !machines.iter().any(|m| &m.name == *name)).cloned().collect();
        for name in &gone {
            state.links.entries.remove(name);
            state.links.seqs.remove(name);
            crate::agent_alerts::forget_machine(&mut state, name);
            state.hub.publish(Topic::Machines, "machine.removed", serde_json::json!({ "name": name }));
        }
        gone
    };

    let mut workers = lock(&hub.workers);
    for name in &gone {
        if let Some(worker) = workers.remove(name) {
            worker.wake.stop();
        }
    }
    if !hub.manager.stopped() {
        for m in &machines {
            if !workers.contains_key(&m.name) {
                workers.insert(m.name.clone(), spawn_worker(inner, &m.name));
            }
        }
    }
    Ok(machines)
}

fn move_kept(state: &mut State, from: &str, to: &str) {
    let moved = state.sessions.rename_snapshots(from, to).and_then(|()| state.sessions.rename_notifications(from, to));
    if let Err(e) = moved {
        tracing::error!(machine = from, error = %e, "cannot move what is stored about a renamed machine");
    }
    crate::agent_alerts::rename_machine(state, from, to);
}

fn spawn_worker(inner: &Arc<Inner>, name: &str) -> Worker {
    let wake = Arc::new(Wake::default());
    let progress = Arc::new(Progress::default());
    let argv_in_use = Arc::new(Mutex::new(None));
    let (weak, thread_name) = (Arc::downgrade(inner), name.to_owned());
    let (w, p, a) = (Arc::clone(&wake), Arc::clone(&progress), Arc::clone(&argv_in_use));
    let handle = std::thread::Builder::new().name(format!("ktrl-link-{name}")).spawn(move || link::run(weak, thread_name, w, p, a));
    if let Err(e) = &handle {
        tracing::error!(error = %e, machine = name, "cannot start a link thread");
    }
    Worker { wake, progress, argv_in_use, handle: handle.ok() }
}

/// Starts the thread that reads core's list now and every 30 s.
pub(crate) fn start_manager(inner: &Arc<Inner>) {
    let weak = Arc::downgrade(inner);
    let wake = Arc::clone(&inner.machines.manager);
    let spawned = std::thread::Builder::new().name("ktrl-machines".into()).spawn(move || {
        loop {
            let Some(inner) = weak.upgrade() else { return };
            if let Err(e) = sync(&inner) {
                tracing::debug!(error = %e.message, "cannot read core's machine list");
            }
            inner.machines.first_sync_done();
            drop(inner);
            if matches!(wake.wait(Some(CATALOG_INTERVAL)), link::Woken::Stopped) {
                return;
            }
        }
    });
    if let Err(e) = spawned {
        tracing::error!(error = %e, "cannot start the machine list thread");
    }
}

/// `daemon.json` changed: a link whose transport command is not the one it runs reconnects with the new one.
pub(crate) fn config_changed(inner: &Arc<Inner>) {
    let config = lock(&inner.config).clone();
    let entries: Vec<(String, Entry)> = inner.state().links.entries.iter().map(|(name, e)| (name.clone(), e.clone())).collect();
    let workers = lock(&inner.machines.workers);
    for (name, entry) in entries {
        let Some(worker) = workers.get(&name) else { continue };
        if effective_argv(&config, &name, Some(&entry)) != *lock(&worker.argv_in_use) {
            worker.wake.kick(false);
        }
    }
}

pub(crate) fn stop(inner: &Inner) {
    inner.machines.stop();
}

fn needs_core(inner: &Inner) -> Result<Arc<dyn MachineCatalog>, RpcError> {
    inner.machines.catalog.clone().ok_or_else(|| RpcError::new(ErrorKind::Unavailable, "this daemon has no herdr-core to keep a machine list"))
}

/// Runs `hc machine <args>` as a step of a run: the command and everything it prints go to the log.
fn hc_step(catalog: &dyn MachineCatalog, step: &crate::run_service::StepHandle, args: &[&str]) -> Result<HcOutput, RpcError> {
    step.log(&format!("$ hc {}", args.join(" ")));
    let output = catalog.hc(args, None, CHANGE_TIMEOUT).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot run hc: {e}")))?;
    for line in output.stdout.lines().chain(output.stderr.lines()) {
        step.log(line);
    }
    if output.code != 0 {
        return Err(hc_error(&output));
    }
    Ok(output)
}

/// Waits until an attempt that started after `before` has ended, or `timeout` passes.
fn settle(progress: &Progress, before: u64, timeout: Duration) {
    let until = Instant::now() + timeout;
    while !progress.settled_after(before) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn settle_timeout(inner: &Inner) -> Duration {
    let link = lock(&inner.config).link.clone();
    link.connect() * 2 + link.read() + Duration::from_secs(1)
}

fn view_of(inner: &Inner, name: &str) -> Result<MachineView, RpcError> {
    inner.state().links.entries.get(name).map(|e| view(name, e)).ok_or_else(|| route::not_linked(name))
}

/// Runs `work` as the body of a run on its own thread. The receiver answers once the run has ended.
fn run_in_thread(inner: &Arc<Inner>, kind: &str, title: String, work: impl FnOnce(&RunHandle) -> Result<(), RpcError> + Send + 'static) -> Result<(String, Receiver<Result<(), RpcError>>), RpcError> {
    let handle = start(inner, RunSpec { kind: kind.to_owned(), title, links: Links::default() })?;
    let run_id = handle.run().id.clone();
    let (tx, rx) = channel();
    std::thread::Builder::new()
        .name("ktrl-machine-run".into())
        .spawn(move || {
            let outcome = work(&handle).map_err(|e| if handle.is_cancelled() { cancelled() } else { e });
            handle.finish(outcome.as_ref().map(|_| ()).map_err(|e| e.message.clone()));
            let _ = tx.send(outcome);
        })
        .map_err(|e| {
            tracing::error!(error = %e, "cannot start a machine run thread");
            RpcError::new(ErrorKind::Internal, "internal error")
        })?;
    Ok((run_id, rx))
}

/// `hc machine add` for `target` in ktrl's core session there (`pin::SESSION`).
fn add_args<'a>(target: &'a str, via: bool, name: Option<&'a str>) -> Vec<&'a str> {
    let mut args = vec!["machine", "add"];
    if via {
        args.extend(["--via", target]);
    } else {
        args.push(target);
    }
    args.extend(["--json", "--session", core_client::pin::SESSION]);
    if let Some(name) = name {
        args.extend(["--name", name]);
    }
    args
}

/// Core must reach the machine in the herdr-core session ktrl uses there, or the
/// hub cannot see the terminals of that machine's sessions. Core has no command
/// that changes an entry's session, so a wrong entry is removed and added again;
/// the machine's terminals keep running. A failed add puts the old entry back.
fn session_step(inner: &Arc<Inner>, catalog: &dyn MachineCatalog, run: &RunHandle, name: &str) -> Result<(), RpcError> {
    in_step(run, "Check the core session", |step| {
        let want = core_client::pin::SESSION;
        let listed = sync(inner)?;
        let m = listed.iter().find(|m| m.name == name).ok_or_else(|| route::not_linked(name))?;
        if m.session.as_deref() == Some(want) {
            step.log(&format!("core reaches {name} in session {want}"));
            return Ok(());
        }
        let target = m.target.clone().ok_or_else(|| RpcError::new(ErrorKind::Unavailable, format!("core lists no target for {name}, so it cannot add it again in session {want}")))?;
        let had = m.session.clone();
        step.log(&format!("core reaches {name} in session {}: adding it again in session {want}; its terminals keep running", had.as_deref().unwrap_or("default")));
        hc_step(catalog, step, &["machine", "rm", name, "--json"])?;
        if let Err(e) = hc_step(catalog, step, &add_args(&target, m.via, Some(name))) {
            let mut back = add_args(&target, m.via, Some(name));
            back.retain(|a| *a != "--session" && *a != want);
            if let Some(had) = &had {
                back.extend(["--session", had.as_str()]);
            }
            let restored = hc_step(catalog, step, &back).is_ok();
            sync(inner)?;
            return Err(if restored { e } else { RpcError::new(e.kind(), format!("{}; core no longer lists {name}: add it again with `ktrl machine add {target} --name {name}`", e.message)) });
        }
        sync(inner)?;
        Ok(())
    })
}

fn install_step(inner: &Arc<Inner>, run: &RunHandle, name: &str) -> Result<(), RpcError> {
    in_step(run, "Install ktrl", |step| {
        if has_argv_override(inner, name) {
            step.log(&format!("skipped: machines.{name}.argv in daemon.json replaces the ssh transport"));
            return Ok(());
        }
        let installer = inner.machines.installer.as_ref().ok_or_else(|| RpcError::new(ErrorKind::Unavailable, "this daemon runs without herdr-core, so it cannot install ktrl"))?;
        installer.install(name, &|line| step.log(line))
    })
}

/// Removes the ktrl binaries this install replaced, once the link runs the new
/// one (that link has stopped an older daemon). A failure here leaves old files
/// behind and nothing else, so the step shows it and the run still succeeds.
fn prune_step(inner: &Arc<Inner>, run: &RunHandle, name: &str) {
    let _ = in_step(run, "Remove older ktrl", |step| {
        if has_argv_override(inner, name) {
            step.log(&format!("skipped: machines.{name}.argv in daemon.json replaces the ssh transport"));
            return Ok(());
        }
        let Some(installer) = inner.machines.installer.as_ref() else { return Ok(()) };
        installer.prune(name, &|line| step.log(line)).inspect_err(|e| step.log(&e.message))
    });
}

/// The link attempts started so far. The link step waits for one that starts
/// after the install: an attempt from before it (the link starts as soon as core
/// lists the machine) failed with ktrl not there yet.
fn attempts_so_far(inner: &Inner, name: &str) -> u64 {
    inner.machines.progress(name).map_or(0, |p| p.started.load(std::sync::atomic::Ordering::SeqCst))
}

fn open_link_step(inner: &Arc<Inner>, run: &RunHandle, name: &str, before: u64, kick: bool) -> Result<(), RpcError> {
    in_step(run, "Open the link", |step| {
        let progress = inner.machines.progress(name).ok_or_else(|| route::not_linked(name))?;
        if kick && let Some(worker) = lock(&inner.machines.workers).get(name) {
            worker.wake.kick(false);
        }
        settle(&progress, before, settle_timeout(inner));
        let machine = view_of(inner, name)?;
        step.log(&format!("{name}: {}", machine.link.as_str()));
        if machine.link == LinkState::Connected {
            return Ok(());
        }
        let why = machine.error.unwrap_or_else(|| "the link did not come up in time".to_owned());
        Err(RpcError::new(ErrorKind::Unavailable, format!("{name} is {}: {why}", machine.link.as_str())))
    })
}

fn add(inner: &Arc<Inner>, input: MachineAddIn) -> Result<MachineAddOut, RpcError> {
    let catalog = needs_core(inner)?;
    let wanted = input.name.clone().unwrap_or_else(|| host_of(&input.target));
    let target = input.target.clone();
    let (worker_inner, found) = (Arc::clone(inner), Arc::new(Mutex::new(wanted.clone())));
    let resolved = Arc::clone(&found);
    let (run_id, outcome) = run_in_thread(inner, ADD_KIND, format!("Add machine {}", input.target), move |run| {
        let inner = &worker_inner;
        in_step(run, "Add to herdr-core", |step| {
            let added = hc_step(catalog.as_ref(), step, &add_args(&target, false, input.name.as_deref()));
            let listed = sync(inner)?;
            let host = host_of(&target);
            let same_machine = |m: &&CoreMachine| m.target.as_deref() == Some(target.as_str()) || m.host.as_deref() == Some(host.as_str());
            let session = core_client::pin::SESSION;
            let name = match added {
                Ok(out) => serde_json::from_str::<serde_json::Value>(out.stdout.trim())
                    .ok()
                    .and_then(|v| v["name"].as_str().map(str::to_owned))
                    .or_else(|| listed.iter().find(|m| m.name == wanted).map(|m| m.name.clone())),
                // Core has this machine in ktrl's session already: the rest of the add still has to happen.
                Err(e) if e.kind() == ErrorKind::Conflict => match listed.iter().filter(same_machine).find(|m| m.session.as_deref() == Some(session)) {
                    Some(m) => {
                        step.log(&format!("core already has {}: going on with it", m.name));
                        Some(m.name.clone())
                    }
                    None => return Err(e),
                },
                Err(e) => return Err(e),
            }
            .ok_or_else(|| RpcError::new(ErrorKind::Unavailable, format!("core did not list {wanted} after adding it")))?;
            // Core keeps one entry per machine and session, so an earlier entry in another session (an
            // `hc machine add` from a terminal) holds the name the person asked for: it gives the name up.
            let old = listed.iter().filter(same_machine).find(|m| m.name == wanted && m.name != name && m.session.as_deref() != Some(session));
            if let Some(old) = old {
                step.log(&format!("core reached {wanted} in session {}: {name} replaces it", old.session.as_deref().unwrap_or("default")));
                hc_step(catalog.as_ref(), step, &["machine", "rm", &wanted, "--json"])?;
                hc_step(catalog.as_ref(), step, &["machine", "rename", &name, &wanted, "--json"])?;
                sync(inner)?;
                *lock(&resolved) = wanted.clone();
            } else {
                *lock(&resolved) = name;
            }
            Ok(())
        })?;
        let name = lock(&resolved).clone();
        if run.is_cancelled() {
            return Err(cancelled());
        }
        session_step(inner, catalog.as_ref(), run, &name)?;
        install_step(inner, run, &name)?;
        open_link_step(inner, run, &name, attempts_so_far(inner, &name), true)?;
        prune_step(inner, run, &name);
        Ok(())
    })?;
    if input.wait {
        outcome.recv().map_err(|_| RpcError::new(ErrorKind::Internal, "internal error"))??;
    }
    let name = lock(&found).clone();
    Ok(MachineAddOut { machine: view_of(inner, &name).ok(), name, run_id })
}

fn update_machine(inner: &Arc<Inner>, input: MachineUpdateIn) -> Result<MachineUpdateOut, RpcError> {
    let catalog = needs_core(inner)?;
    require_listed(inner, &input.machine)?;
    refuse_app_owned(inner, &input.machine)?;
    let name = input.machine.clone();
    let worker_inner = Arc::clone(inner);
    let (run_id, outcome) = run_in_thread(inner, UPDATE_KIND, format!("Update machine {name}"), {
        let name = name.clone();
        move |run| {
            let inner = &worker_inner;
            session_step(inner, catalog.as_ref(), run, &name)?;
            in_step(run, "Update herdr-core", |step| hc_step(catalog.as_ref(), step, &["machine", "update", &name, "--json"]).map(|_| ()))?;
            sync(inner)?;
            install_step(inner, run, &name)?;
            open_link_step(inner, run, &name, attempts_so_far(inner, &name), true)?;
            prune_step(inner, run, &name);
            Ok(())
        }
    })?;
    if input.wait {
        outcome.recv().map_err(|_| RpcError::new(ErrorKind::Internal, "internal error"))??;
    }
    Ok(MachineUpdateOut { machine: name, run_id })
}

/// A machine whose own ktrlr app owns its daemon updates itself from its channel. A ktrl from here would move its stores
/// past that app, and no downgrade undoes it (release channels, doc section 7).
fn refuse_app_owned(inner: &Inner, name: &str) -> Result<(), RpcError> {
    let state = inner.state();
    let Some(entry) = state.links.entries.get(name).filter(|entry| entry.owner == ktrlr_proto::Owner::App) else { return Ok(()) };
    let channel = entry.channel.as_deref().map(|c| format!(" from its {c} channel")).unwrap_or_default();
    Err(RpcError::new(ErrorKind::Conflict, format!("{name} runs its own Ktrlr app, which updates it{channel}: this machine does not install ktrl there"))
        .hint(format!("update Ktrlr on {name} itself (Settings > Updates there)")))
}

/// Refreshes core's list and refuses a name it does not hold.
fn require_listed(inner: &Arc<Inner>, name: &str) -> Result<(), RpcError> {
    let listed = sync(inner)?;
    if listed.iter().any(|m| m.name == name) { Ok(()) } else { Err(route::not_linked(name)) }
}

fn remove(inner: &Arc<Inner>, input: MachineRemoveIn) -> Result<MachineRemoveOut, RpcError> {
    let catalog = needs_core(inner)?;
    require_listed(inner, &input.machine)?;
    let output = catalog.hc(&["machine", "rm", &input.machine, "--json"], None, CHANGE_TIMEOUT).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot run hc: {e}")))?;
    if output.code != 0 {
        return Err(hc_error(&output));
    }
    inner.machines.peers.remove(&input.machine);
    sync(inner)?;
    Ok(MachineRemoveOut { machine: input.machine })
}

fn connect(inner: &Arc<Inner>, input: MachineConnectIn) -> Result<MachineConnectOut, RpcError> {
    if inner.machines.progress(&input.machine).is_none() {
        require_listed(inner, &input.machine)?;
    }
    let progress = inner.machines.progress(&input.machine).ok_or_else(|| route::not_linked(&input.machine))?;
    let before = progress.started.load(std::sync::atomic::Ordering::SeqCst);
    if let Some(worker) = lock(&inner.machines.workers).get(&input.machine) {
        worker.wake.kick(input.accept);
    }
    settle(&progress, before, settle_timeout(inner));
    Ok(MachineConnectOut { machine: view_of(inner, &input.machine)? })
}

/// `daemon.json` as it was before a machine's entry moved.
struct MovedEntry {
    path: PathBuf,
    text: String,
}

impl MovedEntry {
    fn restore(&self, inner: &Inner) {
        let _writing = crate::config::writing();
        if let Err(e) = std::fs::write(&self.path, &self.text) {
            tracing::error!(error = %e, path = %self.path.display(), "cannot put daemon.json back after core refused a rename");
        }
        reload_config(inner);
    }
}

fn reload_config(inner: &Inner) {
    let mut config = lock(&inner.config);
    *config = crate::config::load(&inner.options.paths.config_home, &config);
}

/// Moves `machines.<from>` of daemon.json to `machines.<to>` and applies the result to the live config at once,
/// so the link of the new name starts with the override. Runs before core renames: a write that fails then
/// leaves core and the file as they were. A file with no entry for `from` stays untouched.
fn move_config_entry(inner: &Inner, from: &str, to: &str) -> Result<Option<MovedEntry>, RpcError> {
    // The watcher reads under this lock. Without it, it could read the file half written and drop every machine's override.
    let _writing = crate::config::writing();
    let path = inner.options.paths.config_home.join(crate::config::FILE);
    let text = match crate::config::read_past_a_save(&inner.options.paths.config_home) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(RpcError::new(ErrorKind::Unavailable, format!("cannot read {}: {e}; nothing changed", path.display()))),
    };
    let refused = |reason: String| RpcError::new(ErrorKind::Invalid, format!("{reason}; nothing changed")).hint(format!("edit {} first", path.display()));
    let Some(moved) = crate::config::renamed_machine_key(&text, from, to).map_err(refused)? else { return Ok(None) };
    // In place, not through a temporary file: a file the person made read-only stays unchanged.
    std::fs::write(&path, &moved).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot write {}: {e}; nothing changed", path.display())))?;
    reload_config(inner);
    Ok(Some(MovedEntry { path, text }))
}

fn rename(inner: &Arc<Inner>, input: MachineRenameIn) -> Result<MachineRenameOut, RpcError> {
    let catalog = needs_core(inner)?;
    require_listed(inner, &input.machine)?;
    // Until the end of the sync below: a sync of another thread would see the old name as a removed machine and drop what is kept about it.
    let one_at_a_time = lock(&inner.machines.sync_lock);
    let moved = move_config_entry(inner, &input.machine, &input.name)?;
    let renamed = match catalog.hc(&["machine", "rename", &input.machine, &input.name, "--json"], None, CHANGE_TIMEOUT) {
        Ok(output) if output.code == 0 => Ok(()),
        Ok(output) => Err(hc_error(&output)),
        Err(e) => Err(RpcError::new(ErrorKind::Unavailable, format!("cannot run hc: {e}"))),
    };
    if let Err(e) = renamed {
        if let Some(before) = moved {
            before.restore(inner);
        }
        return Err(e);
    }
    inner.machines.peers.rename(&input.machine, &input.name);
    sync_locked(inner, Some((&input.machine, &input.name)))?;
    drop(one_at_a_time);
    if let Some(progress) = inner.machines.progress(&input.name) {
        settle(&progress, 0, settle_timeout(inner));
    }
    Ok(MachineRenameOut { machine: view_of(inner, &input.name)? })
}

fn list(inner: &Arc<Inner>) -> MachineListOut {
    // A failed read keeps the last list; the error is in `core_error` and in the entry state.
    let _ = sync(inner);
    let state = inner.state();
    let mut machines = vec![local_view(inner)];
    machines.extend(state.links.entries.iter().map(|(name, entry)| view(name, entry)));
    MachineListOut { machines, core_error: state.links.core_error.clone() }
}

/// Finds a program as the person's login shell here does: a launcher's popup
/// runs its command in that shell, so PATH comes from their profile.
const WHICH: &str = r#"shell=${SHELL:-/bin/sh}
case "${shell##*/}" in
  fish) exec "$shell" -lic 'command -v $argv[1]' "$1" ;;
  sh|bash|zsh|dash|ksh) exec "$shell" -lic 'command -v "$1"' "$shell" "$1" ;;
  *) exec sh -c 'command -v "$1"' sh "$1" ;;
esac"#;

fn which(input: MachineWhichIn) -> Result<MachineWhichOut, RpcError> {
    let found = if cfg!(windows) {
        on_path(&input.command)
    } else {
        let mut command = std::process::Command::new("sh");
        command.args(["-c", WHICH, "sh", &input.command]);
        let output =
            catalog::capture_command(command, None, Duration::from_secs(15)).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot run a shell to look for {}: {e}", input.command)))?;
        // Profiles may print; command -v prints last.
        let last = String::from_utf8_lossy(&output.stdout).lines().map(str::trim).filter(|l| !l.is_empty()).last().map(str::to_owned);
        last.filter(|_| output.code == 0)
    };
    Ok(MachineWhichOut { machine: LOCAL.to_owned(), command: input.command, found })
}

/// Finds every program in one login shell here: one line `ktrlr-has:<program>:<path>` per program found.
/// An alias does not count (a session starts its agent with `exec`, which cannot run one); a function does.
const WHICH_ALL: &str = r#"shell=${SHELL:-/bin/sh}
probe='for p in "$@"; do unalias -- "$p" 2>/dev/null; f=$(command -v "$p" 2>/dev/null) && printf "ktrlr-has:%s:%s\n" "$p" "$f"; done; exit 0'
fish_probe='for p in $argv; set f (command -v $p 2>/dev/null); and printf "ktrlr-has:%s:%s\n" $p $f; end'
case "${shell##*/}" in
  fish) exec "$shell" -lic "$fish_probe" "$@" ;;
  sh|bash|zsh|dash|ksh) exec "$shell" -lic "$probe" "$shell" "$@" ;;
  *) exec sh -c "$probe" sh "$@" ;;
esac"#;

/// `which` for several programs in one shell start. Each answer is the path the
/// shell printed, or None for a program it cannot find.
pub(crate) fn which_all(commands: &[String]) -> Result<Vec<Option<String>>, String> {
    if cfg!(windows) {
        return Ok(commands.iter().map(|c| on_path(c)).collect());
    }
    let mut command = std::process::Command::new("sh");
    command.args(["-c", WHICH_ALL, "sh"]).args(commands);
    let output = catalog::capture_command(command, None, Duration::from_secs(15)).map_err(|e| format!("cannot run a shell to look for agents: {e}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    // Profiles may print too: only the marked lines count.
    let found: Vec<(&str, &str)> = stdout.lines().filter_map(|line| line.trim().strip_prefix("ktrlr-has:")?.split_once(':')).collect();
    Ok(commands.iter().map(|c| found.iter().find(|(p, _)| p == c).map(|(_, path)| path.to_string())).collect())
}

/// Where Windows finds `command` from PATH, trying each PATHEXT ending (`claude` is `claude.cmd` there). Windows has no
/// login shell whose profile changes PATH, so the daemon's own PATH is the one a launcher's command gets.
pub(crate) fn on_path(command: &str) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    let pathext = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    find_on_path(command, std::env::split_paths(&path), &pathext).map(|p| p.to_string_lossy().into_owned())
}

fn find_on_path(command: &str, dirs: impl IntoIterator<Item = PathBuf>, pathext: &str) -> Option<PathBuf> {
    let given = Path::new(command);
    let endings: Vec<&str> = if given.extension().is_some() { vec![""] } else { pathext.split(';').filter(|e| !e.is_empty()).collect() };
    let candidates = |dir: &Path| endings.iter().map(|ending| dir.join(format!("{command}{ending}"))).collect::<Vec<_>>();
    if given.components().count() > 1 {
        return candidates(Path::new("")).into_iter().find(|p| p.is_file());
    }
    dirs.into_iter().flat_map(|dir| candidates(&dir)).find(|p| p.is_file())
}

pub fn machine_handlers(router: &mut Router) {
    router.bind_free::<MachineList>(|inner, _, _| Ok(list(inner)));
    router.bind_free::<MachineAdd>(|inner, _, input| add(inner, input));
    router.bind_free::<MachineUpdate>(|inner, _, input| update_machine(inner, input));
    router.bind_free::<MachineRemove>(|inner, _, input| remove(inner, input));
    router.bind_free::<MachineConnect>(|inner, _, input| connect(inner, input));
    router.bind_free::<MachineRename>(|inner, _, input| rename(inner, input));
    router.bind_free::<MachineWhich>(|_, _, input| which(input));
    router.bind_free::<MachineSurface>(|inner, _, input| surface_of(inner, input));
}

/// The hub answers from what it keeps, so an older machine whose ktrl has no such op still has an answer.
fn surface_of(inner: &Inner, input: MachineSurfaceIn) -> Result<MachineSurfaceOut, RpcError> {
    let surface = if input.machine == LOCAL {
        let own = crate::surface::own();
        Some((own.hash.clone(), Arc::new(own.surface.clone())))
    } else {
        let hash = inner.state().links.entries.get(&input.machine).map(|entry| entry.surface.clone()).ok_or_else(|| route::not_linked(&input.machine))?;
        hash.and_then(|hash| inner.machines.surfaces.cached(&hash).map(|surface| (hash, surface)))
    };
    Ok(match surface {
        Some((hash, surface)) => MachineSurfaceOut { machine: input.machine, hash: Some(hash), ops: surface.ops.clone(), capabilities: surface.capabilities.clone() },
        None => MachineSurfaceOut { machine: input.machine, hash: None, ops: BTreeMap::new(), capabilities: Vec::new() },
    })
}

#[cfg(test)]
mod path_tests {
    use super::find_on_path;

    #[test]
    fn a_command_is_found_with_a_pathext_ending_in_the_first_dir_that_has_it() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        std::fs::write(second.path().join("claude.CMD"), "").unwrap();
        std::fs::write(second.path().join("git.EXE"), "").unwrap();
        std::fs::write(first.path().join("git.EXE"), "").unwrap();
        let dirs = || vec![first.path().to_path_buf(), second.path().to_path_buf()];
        assert_eq!(find_on_path("claude", dirs(), ".EXE;.CMD"), Some(second.path().join("claude.CMD")));
        assert_eq!(find_on_path("git", dirs(), ".EXE;.CMD"), Some(first.path().join("git.EXE")));
        assert_eq!(find_on_path("git.EXE", dirs(), ".EXE;.CMD"), Some(first.path().join("git.EXE")), "a name with its ending is taken as is");
        assert_eq!(find_on_path("codex", dirs(), ".EXE;.CMD"), None);
        let full = second.path().join("claude");
        assert_eq!(find_on_path(&full.to_string_lossy(), Vec::new(), ".CMD"), Some(second.path().join("claude.CMD")), "a path is not searched for");
    }
}

#[cfg(test)]
mod rename_tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::move_config_entry;

    #[test]
    fn the_config_watcher_never_reads_a_rename_half_written() {
        let root = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(root.path());
        let file = daemon.inner.options.paths.config_home.join(crate::config::FILE);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, r#"{"machines": {"box": {"argv": ["true"]}}}"#).unwrap();
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let watcher = scope.spawn(|| {
                let mut torn = 0;
                while !done.load(Ordering::SeqCst) {
                    let _reading = crate::config::writing();
                    torn += usize::from(!std::fs::read_to_string(&file).unwrap().ends_with("}}}"));
                }
                torn
            });
            for _ in 0..500 {
                move_config_entry(&daemon.inner, "box", "crate").unwrap();
                move_config_entry(&daemon.inner, "crate", "box").unwrap();
            }
            done.store(true, Ordering::SeqCst);
            assert_eq!(watcher.join().unwrap(), 0, "reads that found the file cut short");
        });
    }

    #[test]
    fn a_rename_during_an_editors_save_moves_the_saved_entry() {
        let root = tempfile::tempdir().unwrap();
        let daemon = crate::Daemon::open_for_test(root.path());
        let file = daemon.inner.options.paths.config_home.join(crate::config::FILE);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "").unwrap();
        let editor = std::thread::spawn({
            let file = file.clone();
            move || {
                // timing: the rename must read the file while it is empty, between the editor's truncate and its write.
                std::thread::sleep(std::time::Duration::from_millis(50));
                std::fs::write(file, r#"{"log": "debug", "machines": {"box": {"argv": ["true"]}}}"#).unwrap();
            }
        });
        let moved = move_config_entry(&daemon.inner, "box", "crate");
        editor.join().unwrap();
        assert!(moved.is_ok_and(|moved| moved.is_some()), "the rename read the saved file");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), r#"{"log": "debug", "machines": {"crate": {"argv": ["true"]}}}"#);
    }
}
