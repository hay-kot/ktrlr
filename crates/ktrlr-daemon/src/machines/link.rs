//! The link to one machine: a thread that opens the call and events
//! relays (and beside them the one for ends, `ends`), watches the events heartbeat, and reconnects with a backoff.
//! Only the link decides a machine's state: a failed call is that call's
//! error, never a reason to mark the machine offline.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use ktrlr_kernel::Timestamp;
use ktrlr_ops::core::machines::LinkState;
use ktrlr_proto::surface::Surface;
use ktrlr_proto::{Snapshot, SubscribeResult, request};
use serde_json::json;

use super::conn::Conn;
use super::ends::{Ends, Peer};
use super::install::KtrlVersion;
use super::queue::{Inbox, queue};
use super::relay::{HandshakeError, Input, Line, Relay, Stream, hello, reply_to};
use super::{Entry, remote, update};
use crate::config::LinkConfig;
use crate::{Inner, lock};

/// How a thread sleeps until something happens to it.
#[derive(Default)]
pub(super) struct Wake {
    state: Mutex<WakeState>,
    changed: Condvar,
}

#[derive(Default)]
struct WakeState {
    stop: bool,
    kicked: bool,
    accept: bool,
}

pub(super) enum Woken {
    Stopped,
    Kicked,
    Timeout,
}

impl Wake {
    /// Ends the thread's sleep and asks it to try again now. `accept` takes a changed machine id.
    pub(super) fn kick(&self, accept: bool) {
        let mut state = lock(&self.state);
        state.kicked = true;
        state.accept |= accept;
        self.changed.notify_all();
    }

    pub(super) fn stop(&self) {
        lock(&self.state).stop = true;
        self.changed.notify_all();
    }

    pub(super) fn stopped(&self) -> bool {
        lock(&self.state).stop
    }

    fn take_kick(&self) -> bool {
        std::mem::take(&mut lock(&self.state).kicked)
    }

    fn take_accept(&self) -> bool {
        std::mem::take(&mut lock(&self.state).accept)
    }

    /// Sleeps for `timeout`, or until a kick or stop when there is none.
    pub(super) fn wait(&self, timeout: Option<Duration>) -> Woken {
        let until = timeout.map(|t| Instant::now() + t);
        let mut state = lock(&self.state);
        loop {
            if state.stop {
                return Woken::Stopped;
            }
            if std::mem::take(&mut state.kicked) {
                return Woken::Kicked;
            }
            state = match until {
                Some(until) => {
                    let left = until.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Woken::Timeout;
                    }
                    self.changed.wait_timeout(state, left).unwrap_or_else(|e| e.into_inner()).0
                }
                None => self.changed.wait(state).unwrap_or_else(|e| e.into_inner()),
            };
        }
    }
}

/// How many attempts the link has started and ended, so `machine.connect` can wait for the one it asked for.
#[derive(Default)]
pub(super) struct Progress {
    pub started: AtomicU64,
    pub finished: AtomicU64,
}

impl Progress {
    /// True once an attempt that began after `before` started has ended.
    pub(super) fn settled_after(&self, before: u64) -> bool {
        let started = self.started.load(Ordering::SeqCst);
        started > before && self.finished.load(Ordering::SeqCst) >= started
    }
}

/// What one attempt reads from config and core's list, taken when it starts.
struct Settings {
    argv: Option<Vec<String>>,
    link: LinkConfig,
}

fn settings(inner: &Inner, name: &str) -> Settings {
    let config = lock(&inner.config).clone();
    let entry = inner.state().links.entries.get(name).cloned();
    Settings { argv: super::effective_argv(&config, name, entry.as_ref()), link: config.link }
}

struct Established {
    call: Arc<Conn>,
    _events: Relay,
    inbox: Inbox,
    /// The remote's seq and snapshot from its `events.subscribe` reply.
    initial: (u64, Snapshot),
    version: String,
    machine_id: String,
    /// The remote's surface with its hash; None from a daemon that predates surfaces.
    surface: Option<(String, Arc<Surface>)>,
    owner: ktrlr_proto::Owner,
    channel: Option<String>,
    warning: Option<String>,
}

pub(super) struct Failed {
    state: LinkState,
    pub(super) error: String,
}

fn offline(error: impl Into<String>) -> Failed {
    Failed { state: LinkState::Offline, error: error.into() }
}

/// What the transport's stderr says about why it ended, in the vocabulary of core's states.
fn classify(stderr: &str) -> LinkState {
    let lower = stderr.to_lowercase();
    if lower.contains("host key verification failed") || lower.contains("remote host identification has changed") {
        LinkState::HostKey
    } else if lower.contains("permission denied") {
        LinkState::NeedsLogin
    } else if lower.contains("no such file or directory") || lower.contains("command not found") || stderr.lines().any(is_a_shells_not_found) {
        LinkState::NotInstalled
    } else {
        LinkState::Offline
    }
}

/// dash and busybox ash say `sh: 1: /path/ktrl-0.1.339: not found` (dash puts the line number in). Only that whole shape counts:
/// ssh's own lines can end in "not found" too, with words in between. The command must be a ktrl: a via command's missing helper
/// (`sh: 1: fly: not found` from the local sh) has the same shape and means the machine was never reached.
fn is_a_shells_not_found(line: &str) -> bool {
    let Some(rest) = line.trim().strip_suffix(": not found") else { return false };
    let parts: Vec<&str> = rest.split(": ").collect();
    let word = |part: &&str| !part.is_empty() && !part.contains(char::is_whitespace);
    let ktrl = |command: &&str| word(command) && command.rsplit('/').next().is_some_and(|name| name.starts_with("ktrl-"));
    match parts.as_slice() {
        [shell, command] => word(shell) && ktrl(command),
        [shell, line, command] => word(shell) && line.bytes().all(|b| b.is_ascii_digit()) && !line.is_empty() && ktrl(command),
        _ => false,
    }
}

fn transport_failure(what: &str, relay: &Relay) -> Failed {
    // The stderr thread may still be reading what the transport printed last.
    std::thread::sleep(Duration::from_millis(50));
    let stderr = relay.stderr();
    let tail: String = stderr.chars().rev().take(400).collect::<Vec<_>>().into_iter().rev().collect();
    let error = if tail.is_empty() { what.to_owned() } else { format!("{what}: {tail}") };
    Failed { state: classify(&stderr), error }
}

pub(super) fn failure_of(error: HandshakeError, relay: &Relay) -> Failed {
    match error {
        HandshakeError::Transport(what) => transport_failure(&what, relay),
        HandshakeError::Generation(what) => Failed { state: LinkState::Incompatible, error: what },
    }
}

fn attempt(weak: &Weak<Inner>, name: &str, settings: &Settings, accept: bool, wake: &Wake) -> Result<Established, Failed> {
    let Some(argv) = &settings.argv else {
        return Err(offline(format!("core lists no ssh target for {name} and daemon.json has no machines.{name}.argv")));
    };
    let stop = || wake.stopped();
    let link = &settings.link;
    let (tx, inbox) = queue();

    let call = Relay::spawn(argv, Stream::Call, tx.clone()).map_err(|e| offline(e.to_string()))?;
    let greeting = hello(&call, &inbox, link.connect(), link.write(), &stop).map_err(|e| failure_of(e, &call))?;
    let machine_id = greeting.result.machine_id.clone();
    if machine_id.is_empty() {
        return Err(Failed { state: LinkState::Incompatible, error: format!("ktrl {} on the machine sent no machine id: it is older than this daemon", greeting.result.version) });
    }
    let Some(inner) = weak.upgrade() else { return Err(offline("the daemon is stopping")) };
    let known = inner.machines.peers.get(name);
    if let Some(known) = known.filter(|known| *known != machine_id && !accept) {
        return Err(Failed {
            state: LinkState::IdentityChanged,
            error: format!("{name} now answers as machine {machine_id}, not {known}; run machine.connect with accept if the machine was rebuilt"),
        });
    }
    let cached = Some(greeting.result.surface.as_str()).filter(|h| !h.is_empty()).map(|hash| (hash.to_owned(), inner.machines.surfaces.cached(hash)));
    drop(inner);
    let surface = match cached {
        None => None,
        Some((hash, Some(surface))) => Some((hash, surface)),
        Some((hash, None)) => Some(fetch_surface(weak, &call, &inbox, &hash, link, &stop)?),
    };

    let events = Relay::spawn(argv, Stream::Events, tx).map_err(|e| offline(e.to_string()))?;
    let second = hello(&events, &inbox, link.connect(), link.write(), &stop).map_err(|e| failure_of(e, &events))?;
    if second.result.machine_id != machine_id {
        return Err(offline("the call and events streams reached different daemons"));
    }
    events.send(&request(json!(2), "events.subscribe", json!({ "topics": remote::topics(&second.result.features) })), link.write()).map_err(offline)?;
    let initial = match reply_to(&inbox, Stream::Events, 2, link.read(), &stop) {
        Ok((Ok(reply), _)) => {
            let mut initial = serde_json::from_value::<SubscribeResult>(reply).map_err(|e| offline(format!("events.subscribe answered with something else: {e}")))?;
            super::qualify::snapshot_from_remote(&mut initial.snapshot);
            initial
        }
        // An older ktrl rejects a topic it does not know; its whole link would stay offline, so offer the update instead.
        Ok((Err(e), _)) if e.message.contains("unknown variant") => {
            return Err(Failed {
                state: LinkState::Incompatible,
                error: format!(
                    "ktrl {} on the machine does not know every events topic: it is older than this daemon ({}). Update the machine to run ktrl {} there",
                    greeting.result.version,
                    e.message,
                    env!("CARGO_PKG_VERSION")
                ),
            });
        }
        Ok((Err(e), _)) => return Err(offline(format!("events.subscribe refused: {}", e.message))),
        Err(what) => return Err(transport_failure(&what, &events)),
    };
    if let Some(inner) = weak.upgrade() {
        inner.machines.peers.set(name, &machine_id);
    }
    let warning = greeting.noise.or(second.noise);
    let conn = Conn::new(name, call, surface.as_ref().map(|(_, s)| Arc::clone(s)), greeting.result.version.clone());
    Ok(Established {
        call: conn,
        _events: events,
        inbox,
        initial: (initial.seq, initial.snapshot),
        version: greeting.result.version,
        machine_id,
        surface,
        owner: greeting.result.owner,
        channel: greeting.result.channel,
        warning,
    })
}

/// The remote's surface by `daemon.surface`, for a hash the hub has not cached.
fn fetch_surface(weak: &Weak<Inner>, call: &Relay, inbox: &Inbox, hash: &str, link: &LinkConfig, stop: &dyn Fn() -> bool) -> Result<(String, Arc<Surface>), Failed> {
    call.send(&request(json!(3), "daemon.surface", json!({})), link.write()).map_err(offline)?;
    let reply = match reply_to(inbox, Stream::Call, 3, link.read(), stop) {
        Ok((Ok(reply), _)) => reply,
        Ok((Err(e), _)) => return Err(offline(format!("daemon.surface refused: {}", e.message))),
        Err(what) => return Err(transport_failure(&what, call)),
    };
    let surface: Surface = serde_json::from_value(reply["surface"].clone()).map_err(|e| offline(format!("daemon.surface answered with something else: {e}")))?;
    if surface.hash() != hash {
        return Err(offline("daemon.surface sent a surface whose hash is not the one its hello named"));
    }
    let Some(inner) = weak.upgrade() else { return Err(offline("the daemon is stopping")) };
    Ok(inner.machines.surfaces.store(surface))
}

/// Why a connected link ended.
enum Ended {
    Stopped,
    Kicked,
    Lost(String),
}

/// Holds the link until the events stream goes quiet, a relay ends, or someone asks for a reconnect.
fn watch(weak: &Weak<Inner>, name: &str, link: &Established, wake: &Wake) -> Ended {
    let mut last_heard = Instant::now();
    loop {
        if wake.stopped() {
            return Ended::Stopped;
        }
        if wake.take_kick() {
            return Ended::Kicked;
        }
        match link.inbox.recv_timeout(Duration::from_millis(100)) {
            Ok(Input { stream: Stream::Events, line: Line::Text(text) }) => {
                last_heard = Instant::now();
                if let Some(inner) = weak.upgrade() {
                    remote::apply_line(&inner, name, &text);
                    update(&inner, name, |entry| entry.last_seen = Some(Timestamp::now()));
                }
            }
            Ok(Input { stream: Stream::Call, line: Line::Text(text) }) => link.call.deliver(&text),
            Ok(Input { stream, line: Line::Eof }) => return Ended::Lost(format!("the {} stream ended", if stream == Stream::Events { "events" } else { "call" })),
            Err(RecvTimeoutError::Disconnected) => return Ended::Lost("the transport ended".to_owned()),
            Err(RecvTimeoutError::Timeout) => {}
        }
        let Some(inner) = weak.upgrade() else { return Ended::Stopped };
        let silence = lock(&inner.config).link.silence();
        if last_heard.elapsed() > silence {
            return Ended::Lost(format!("no heartbeat for {} s", silence.as_secs_f32()));
        }
    }
}

fn set_failure(weak: &Weak<Inner>, name: &str, failed: &Failed) {
    if let Some(inner) = weak.upgrade() {
        update(&inner, name, |entry| {
            entry.link = failed.state;
            entry.error = Some(failed.error.clone());
            entry.warning = None;
        });
    }
}

/// Takes the call stream out of use: calls that wait fail, and later ones find the machine offline at once.
fn drop_conn(weak: &Weak<Inner>, name: &str, conn: &Arc<Conn>) {
    conn.close();
    if let Some(inner) = weak.upgrade() {
        let mut conns = lock(&inner.machines.conns);
        if conns.get(name).is_some_and(|held| Arc::ptr_eq(held, conn)) {
            conns.remove(name);
        }
    }
}

/// Whether a failure in `now` is worth a warning: a machine that stays offline retries at every backoff, and a warning
/// per retry would bury the rest of the log, so only a change of state is news. Records `now` as the last one logged.
fn is_news(logged: &mut Option<LinkState>, now: LinkState) -> bool {
    logged.replace(now) != Some(now)
}

/// The newest ktrl on a machine reached the default way (no daemon.json argv), found through core. An older ktrl
/// links: the hub checks each call against its surface, and the machine shows as outdated with the update offered.
fn other_ktrl(weak: &Weak<Inner>, name: &str) -> Option<KtrlVersion> {
    let inner = weak.upgrade()?;
    if super::has_argv_override(&inner, name) {
        return None;
    }
    let installer = inner.machines.installer.clone()?;
    drop(inner);
    installer.newest_ktrl(name).inspect_err(|e| tracing::debug!(machine = %name, "cannot list ktrl on the machine: {}", e.message)).ok().flatten()
}

/// The thread of one machine's link. It ends when `wake` is stopped or the daemon is gone.
pub(super) fn run(weak: Weak<Inner>, name: String, wake: Arc<Wake>, progress: Arc<Progress>, argv_in_use: Arc<Mutex<Option<Vec<String>>>>) {
    let mut failures = 0usize;
    let mut logged: Option<LinkState> = None;
    let mut show_connecting = true;
    // Another ktrl on the machine, while this version is not installed there (t-1cedxm9p).
    let mut fallback: Option<KtrlVersion> = None;
    loop {
        if wake.stopped() {
            return;
        }
        let Some(inner) = weak.upgrade() else { return };
        let mut settings = settings(&inner, &name);
        *lock(&argv_in_use) = settings.argv.clone();
        if let (Some(ktrl), Some(argv)) = (fallback, &settings.argv) {
            settings.argv = Some(super::catalog::with_remote_ktrl(argv, ktrl));
        }
        if show_connecting {
            update(&inner, &name, |entry| {
                entry.link = LinkState::Connecting;
                entry.error = None;
            });
        }
        drop(inner);
        progress.started.fetch_add(1, Ordering::SeqCst);
        let accept = wake.take_accept();
        let result = attempt(&weak, &name, &settings, accept, &wake);

        let pause = match result {
            Err(failed)
                if failed.state == LinkState::NotInstalled
                    && fallback.is_none()
                    && let Some(ktrl) = other_ktrl(&weak, &name) =>
            {
                tracing::info!(machine = %name, ktrl = %ktrl, "this ktrl version is not on the machine: linking to the newest one there");
                fallback = Some(ktrl);
                Some(Duration::ZERO)
            }
            Err(mut failed) => {
                fallback = None;
                if failed.state == LinkState::NeedsLogin
                    && let Some(argv) = &settings.argv
                    && let Some(why) = super::ssh_agent::unreachable_agent(argv, &name)
                {
                    failed.error = format!("{why}. {}", failed.error);
                }
                set_failure(&weak, &name, &failed);
                progress.finished.fetch_add(1, Ordering::SeqCst);
                let pause = match failed.state {
                    // Retrying cannot fix these: a person answers with machine.connect or machine.update.
                    LinkState::Incompatible | LinkState::IdentityChanged => None,
                    _ => Some(settings.link.backoff(failures)),
                };
                failures += 1;
                let retry_s = pause.map(|p| p.as_secs_f32());
                if is_news(&mut logged, failed.state) {
                    tracing::warn!(machine = %name, state = ?failed.state, attempt = failures, retry_s, "machine link failed: {}", failed.error);
                } else {
                    tracing::debug!(machine = %name, state = ?failed.state, attempt = failures, retry_s, "machine link still failing: {}", failed.error);
                }
                pause
            }
            Ok(link) => {
                let Some(inner) = weak.upgrade() else { return };
                // The cache and the subscribers get the machine's state before anything shows it connected.
                remote::apply_snapshot(&inner, &name, link.initial.0, link.initial.1.clone(), "snapshot");
                lock(&inner.machines.conns).insert(name.clone(), Arc::clone(&link.call));
                update(&inner, &name, |entry| {
                    entry.link = LinkState::Connected;
                    entry.version = Some(link.version.clone());
                    entry.machine_id = Some(link.machine_id.clone());
                    entry.surface = link.surface.as_ref().map(|(hash, _)| hash.clone());
                    entry.owner = link.owner;
                    entry.channel = link.channel.clone();
                    entry.last_seen = Some(Timestamp::now());
                    entry.error = None;
                    entry.warning = link.warning.clone();
                });
                crate::asks::end_missed(&inner, &name);
                drop(inner);
                progress.finished.fetch_add(1, Ordering::SeqCst);
                tracing::info!(machine = %name, version = %link.version, after_failures = failures, "machine connected");
                failures = 0;
                logged = None;
                let ends = settings.argv.take().map(|argv| {
                    let surface = link.surface.as_ref().map(|(_, surface)| Arc::clone(surface));
                    Ends::open(&weak, Peer { name: name.clone(), argv, link: settings.link.clone(), machine_id: link.machine_id.clone(), surface, version: link.version.clone() })
                });
                let ended = watch(&weak, &name, &link, &wake);
                drop_conn(&weak, &name, &link.call);
                drop(ends);
                // The next link tries this version first again: machine.update may have installed it meanwhile.
                fallback = None;
                match ended {
                    Ended::Stopped => return,
                    Ended::Kicked => {
                        show_connecting = true;
                        continue;
                    }
                    Ended::Lost(why) => {
                        tracing::warn!(machine = %name, "machine link lost: {why}");
                        logged = Some(LinkState::Offline);
                        set_failure(&weak, &name, &Failed { state: LinkState::Offline, error: why });
                        Some(settings.link.backoff(0))
                    }
                }
            }
        };
        match wake.wait(pause) {
            Woken::Stopped => return,
            Woken::Kicked => show_connecting = true,
            Woken::Timeout => show_connecting = false,
        }
    }
}

impl Entry {
    pub(super) fn new(target: Option<String>, via: bool) -> Self {
        Entry {
            target,
            via,
            core_state: None,
            core_version: None,
            core_session: None,
            link: LinkState::Connecting,
            version: None,
            machine_id: None,
            surface: None,
            owner: ktrlr_proto::Owner::Ktrl,
            channel: None,
            last_seen: None,
            error: None,
            warning: None,
        }
    }
}

#[cfg(test)]
mod log_tests {
    use super::*;

    #[test]
    fn a_link_failure_is_warned_once_per_state() {
        let mut logged = None;
        assert!(is_news(&mut logged, LinkState::Offline), "the first failure");
        assert!(!is_news(&mut logged, LinkState::Offline), "the same failure on the next retry");
        assert!(is_news(&mut logged, LinkState::NeedsLogin), "a different failure");
        let mut lost = Some(LinkState::Offline);
        assert!(!is_news(&mut lost, LinkState::Offline), "offline right after a logged loss");
    }
}

#[cfg(test)]
mod classify_tests {
    use super::*;

    #[test]
    fn a_shell_that_cannot_find_this_ktrl_reads_as_not_installed() {
        for stderr in [
            "sh: 1: /home/demo/.local/share/ktrlr/bin/ktrl-0.1.339: not found\n",
            "sh: /home/demo/.local/share/ktrlr/bin/ktrl-0.1.339: not found\n",
            "bash: line 1: /home/demo/.local/share/ktrlr/bin/ktrl-0.1.339: No such file or directory\n",
            "zsh:1: command not found: ktrl\n",
        ] {
            assert_eq!(classify(stderr), LinkState::NotInstalled, "{stderr}");
        }
    }

    #[test]
    fn other_lines_with_not_found_keep_their_state() {
        for (stderr, state) in [
            ("ssh: Could not resolve hostname nowhere: Name or service not known\n", LinkState::Offline),
            ("ssh: Could not resolve hostname nowhere: not found\n", LinkState::Offline),
            ("Warning: Identity file /home/demo/.ssh/missing not accessible: No such file or directory.\ndemo@box: Permission denied (publickey).\n", LinkState::NeedsLogin),
            ("ssh: connect to host box port 22: Connection refused\n", LinkState::Offline),
            ("kex_exchange_identification: read: Connection reset by peer: not found here\n", LinkState::Offline),
            ("sh: 1: fly: not found\n", LinkState::Offline),
            ("sh: cloudflared: not found\n", LinkState::Offline),
            ("/bin/sh: 1: exec: cloudflared: not found\n", LinkState::Offline),
            ("sh: x: /p/ktrl-0.1.339: not found\n", LinkState::Offline),
            ("sh: 1: /p/ktrl-0.1.339: not found\ndemo@box: Permission denied (publickey).\n", LinkState::NeedsLogin),
            ("sh: 1: /p/ktrl-0.1.339: not found\nHost key verification failed.\n", LinkState::HostKey),
        ] {
            assert_eq!(classify(stderr), state, "{stderr}");
        }
    }
}
