//! Ports of other machines forwarded to this computer (`port.*`). Each forward
//! is an `ssh -N -L` this daemon runs to the machine's ssh target, from the
//! desktop: machines never reach each other (#165). Forwards are this
//! daemon's processes, so they end with it and are never stored. Only their
//! pids are written down ([`LEDGER`]), so a daemon that starts after one that
//! crashed ends the ssh it left behind.
//!
//! A forward opened for a session (the caller's, or the one `session` names)
//! closes when the last session it was opened for stops, recycles or is
//! deleted, on any machine: [`watch_sessions`] reads the hub's own session
//! events, which carry every linked machine's. One opened by hand, with no
//! session, lasts until `port.close` or the daemon stops.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;

use ktrlr_kernel::Timestamp;
use ktrlr_ops::core::ports::{PortClose, PortCloseOut, PortForward, PortForwardIn, PortForwardView, PortList, PortListOut};
use ktrlr_proto::{ErrorKind, Event, RpcError, Topic};

use crate::{Caller, Inner, Router, lock};

/// How long ssh gets to log in and start listening.
const READY_WITHIN: Duration = Duration::from_secs(15);
/// What is kept of ssh's stderr, for the error when it ends.
const STDERR_KEEP: usize = 4096;
/// In the run dir: `<pid> <local port>` per forward ssh that may still run.
const LEDGER: &str = "forwards.pids";

#[derive(Default)]
pub(crate) struct Forwards {
    live: Mutex<BTreeMap<(String, u16), Live>>,
    /// Every forward ssh not yet reaped, also one still logging in, with its local port, for [`Forwards::kill_now`] and the ledger.
    pids: Mutex<BTreeMap<u32, u16>>,
    /// Where the pids are written down; None until [`Forwards::open_ledger`], as in unit tests.
    ledger: Mutex<Option<PathBuf>>,
}

struct Live {
    child: Child,
    local_port: u16,
    started_at: Timestamp,
    /// The sessions (`machine/id`) it was opened for. Empty: opened by hand, so no session's end closes it.
    owners: BTreeSet<String>,
}

impl Live {
    fn view(&self, machine: &str, port: u16) -> PortForwardView {
        PortForwardView {
            machine: machine.to_owned(),
            port,
            local_port: self.local_port,
            url: format!("http://127.0.0.1:{}", self.local_port),
            started_at: self.started_at,
            sessions: self.owners.iter().cloned().collect(),
        }
    }

    /// Records one more caller of the forward. A call by hand makes it a forward by hand for good: a person who opened
    /// it expects it to stay, whichever session also asked for it.
    fn claim(&mut self, owner: Option<&str>) {
        match owner {
            Some(owner) if !self.owners.is_empty() => {
                self.owners.insert(owner.to_owned());
            }
            Some(_) => {}
            None => self.owners.clear(),
        }
    }
}

impl Forwards {
    /// Drops forwards whose ssh ended (the machine went away, its network dropped).
    fn reap(&self, live: &mut BTreeMap<(String, u16), Live>) {
        live.retain(|_, l| {
            let running = matches!(l.child.try_wait(), Ok(None));
            if !running {
                self.forget(l.child.id());
            }
            running
        });
    }

    /// Closes the forwards whose last owner is `owner`, and forgets `owner` on those other sessions still hold.
    fn session_ended(&self, owner: &str) -> usize {
        let mut ended = Vec::new();
        {
            let mut live = lock(&self.live);
            let keys: Vec<_> = live.iter_mut().filter_map(|(key, l)| (l.owners.remove(owner) && l.owners.is_empty()).then(|| key.clone())).collect();
            for key in keys {
                ended.extend(live.remove(&key));
            }
        }
        for l in &mut ended {
            tracing::info!(session = owner, local_port = l.local_port, "a forward closed with its session");
            self.end(&mut l.child);
        }
        ended.len()
    }

    /// Every session some forward was opened for.
    fn owners(&self) -> BTreeSet<String> {
        lock(&self.live).values().flat_map(|l| l.owners.iter().cloned()).collect()
    }

    pub(crate) fn close_all(&self) {
        for (_, mut l) in std::mem::take(&mut *lock(&self.live)) {
            self.end(&mut l.child);
        }
    }

    /// Kills every forward ssh without waiting or taking the `live` lock: the exit path runs it
    /// before `process::exit`, which skips `Drop`, while a stuck stop may hold anything.
    pub(crate) fn kill_now(&self) {
        let pids = crate::lock(&self.pids);
        // Each pid is a child this daemon has not reaped yet, so it cannot name another process.
        for &pid in pids.keys() {
            spawn::tree::kill_pid(pid);
        }
    }

    fn spawned(&self, child: &Child, local_port: u16) {
        let mut pids = lock(&self.pids);
        pids.insert(child.id(), local_port);
        self.write_ledger(&pids);
    }

    fn forget(&self, pid: u32) {
        let mut pids = lock(&self.pids);
        if pids.remove(&pid).is_some() {
            self.write_ledger(&pids);
        }
    }

    fn write_ledger(&self, pids: &BTreeMap<u32, u16>) {
        let Some(path) = lock(&self.ledger).clone() else { return };
        let text: String = pids.iter().map(|(pid, port)| format!("{pid} {port}\n")).collect();
        if let Err(e) = std::fs::write(&path, text) {
            tracing::warn!(path = %path.display(), error = %e, "cannot write the forward pids: a crash would leave their ssh running");
        }
    }

    /// Ends the forward ssh a daemon before this one left in `run_dir`'s ledger (it crashed or was killed, so it never
    /// stopped them), then keeps this daemon's own there.
    pub(crate) fn open_ledger(&self, run_dir: &Path) {
        let path = run_dir.join(LEDGER);
        for (pid, local_port) in std::fs::read_to_string(&path).unwrap_or_default().lines().filter_map(ledger_line) {
            if is_forward_ssh(pid, local_port) {
                tracing::info!(pid, local_port, "ending a forward ssh an earlier daemon left running");
                spawn::tree::kill_pid(pid);
            }
        }
        *lock(&self.ledger) = Some(path);
        self.write_ledger(&lock(&self.pids));
    }

    fn end(&self, child: &mut Child) {
        let _ = child.kill();
        let _ = child.wait();
        self.forget(child.id());
    }
}

impl Drop for Forwards {
    fn drop(&mut self) {
        self.close_all();
    }
}

fn ledger_line(line: &str) -> Option<(u32, u16)> {
    let (pid, port) = line.split_once(' ')?;
    Some((pid.trim().parse().ok()?, port.trim().parse().ok()?))
}

/// Whether `pid` still runs an ssh that forwards `local_port`: a pid from the ledger may by now name another process.
#[cfg(unix)]
fn is_forward_ssh(pid: u32, local_port: u16) -> bool {
    let Ok(out) = spawn::output(Command::new("ps").args(["-o", "command=", "-p", &pid.to_string()]).stdin(Stdio::null())) else { return false };
    let command = String::from_utf8_lossy(&out.stdout);
    out.status.success() && command.contains("ssh") && command.contains(&format!("-L 127.0.0.1:{local_port}:"))
}

// Ending the forward ssh on Windows is t-f46si8hg: until then the ledger is only kept there.
#[cfg(not(unix))]
fn is_forward_ssh(_pid: u32, _local_port: u16) -> bool {
    false
}

fn free_here(port: u16) -> bool {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
}

fn any_free_port() -> Result<u16, RpcError> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("no free port on this computer: {e}")))?;
    listener.local_addr().map(|a| a.port()).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))
}

/// `machine/id` for a session reference: a bare id is this computer's.
fn owner_key(session: &str) -> String {
    crate::machines::qualify::qualify(sessions::LOCAL_MACHINE, session)
}

/// The session a forward is for: the one `session` names, else the caller when it is one of this computer's sessions.
fn owner_of(inner: &Inner, caller: Option<&Caller>, session: Option<&str>) -> Option<String> {
    if let Some(session) = session.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(owner_key(session));
    }
    let caller = caller.filter(|c| c.foreign_machine.is_none())?;
    inner.state().sessions.get(&caller.id).ok().map(|s| owner_key(&s.id))
}

fn forward(inner: &Arc<Inner>, caller: Option<&Caller>, input: PortForwardIn) -> Result<PortForwardView, RpcError> {
    let key = (input.machine.clone(), input.port);
    let owner = owner_of(inner, caller, input.session.as_deref());
    {
        let mut live = lock(&inner.forwards.live);
        inner.forwards.reap(&mut live);
        if let Some(existing) = live.get_mut(&key) {
            return match input.local_port {
                Some(wanted) if wanted != existing.local_port => {
                    Err(RpcError::new(ErrorKind::Conflict, format!("{}:{} is already forwarded to 127.0.0.1:{}", input.machine, input.port, existing.local_port))
                        .hint(format!("ktrl port close {} {} first", input.machine, input.port)))
                }
                _ => {
                    existing.claim(owner.as_deref());
                    Ok(existing.view(&input.machine, input.port))
                }
            };
        }
    }
    let target = crate::machines::ssh_target(inner, &input.machine)?;
    let local_port = match input.local_port {
        Some(port) if free_here(port) => port,
        Some(port) => return Err(RpcError::new(ErrorKind::Conflict, format!("port {port} is in use on this computer")).hint("leave local_port out to take a free one")),
        None if free_here(input.port) => input.port,
        None => any_free_port()?,
    };
    let argv = crate::machines::forward_argv(&target, local_port, input.port);
    let mut child = spawn::spawn(Command::new(&argv[0]).args(&argv[1..]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()))
        .map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot run {}: {e}", argv[0])).hint("port forwarding needs ssh on this computer"))?;
    let forwards = &inner.forwards;
    forwards.spawned(&child, local_port);
    let stderr = keep_stderr(&mut child);
    if let Err(e) = ready(&mut child, local_port, &stderr, &input.machine) {
        forwards.end(&mut child);
        return Err(e);
    }
    let mut live = lock(&forwards.live);
    // `stop` sets the flag before it closes every forward under this lock, so one that got ready
    // after that sees the flag here instead of outliving the daemon.
    if inner.stopping.load(Ordering::SeqCst) {
        forwards.end(&mut child);
        return Err(RpcError::new(ErrorKind::Unavailable, "the daemon is stopping"));
    }
    if let Some(existing) = live.get_mut(&key) {
        // Another call forwarded the same port while this one waited for ssh: keep that one.
        forwards.end(&mut child);
        existing.claim(owner.as_deref());
        return Ok(existing.view(&input.machine, input.port));
    }
    let entry = Live { child, local_port, started_at: Timestamp::now(), owners: owner.into_iter().collect() };
    let view = entry.view(&input.machine, input.port);
    live.insert(key, entry);
    Ok(view)
}

/// Drains ssh's stderr on a thread, keeping its end: a forward that logs a line per refused
/// connection would otherwise fill the pipe and stall ssh.
fn keep_stderr(child: &mut Child) -> Arc<Mutex<String>> {
    let kept = Arc::new(Mutex::new(String::new()));
    if let Some(mut pipe) = child.stderr.take() {
        let kept = kept.clone();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 1024];
            while let Ok(n) = pipe.read(&mut buffer) {
                if n == 0 {
                    break;
                }
                let mut text = lock(&kept);
                text.push_str(&String::from_utf8_lossy(&buffer[..n]));
                if text.len() > STDERR_KEEP {
                    let cut = text.len() - STDERR_KEEP;
                    let cut = (cut..text.len()).find(|&i| text.is_char_boundary(i)).unwrap_or(text.len());
                    text.drain(..cut);
                }
            }
        });
    }
    kept
}

/// Waits until ssh listens on `local_port`, or says why it could not.
fn ready(child: &mut Child, local_port: u16, stderr: &Mutex<String>, machine: &str) -> Result<(), RpcError> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, local_port));
    let started = Instant::now();
    while started.elapsed() < READY_WITHIN {
        if let Ok(Some(status)) = child.try_wait() {
            // Let the stderr thread take ssh's last words.
            std::thread::sleep(Duration::from_millis(100));
            let said = lock(stderr).trim().to_owned();
            let why = if said.is_empty() { format!("ssh ended ({status})") } else { said };
            return Err(RpcError::new(ErrorKind::Unavailable, format!("cannot forward from {machine}: {why}")).hint(format!("ssh to {machine} must log in without asking: check it in a terminal")));
        }
        if TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(RpcError::new(ErrorKind::Unavailable, format!("ssh to {machine} did not start forwarding within {} s; nothing is forwarded", READY_WITHIN.as_secs())))
}

fn list(inner: &Inner, machine: Option<&str>) -> Vec<PortForwardView> {
    let mut live = lock(&inner.forwards.live);
    inner.forwards.reap(&mut live);
    live.iter().filter(|((m, _), _)| machine.is_none_or(|wanted| wanted == m)).map(|((m, port), l)| l.view(m, *port)).collect()
}

fn close(inner: &Inner, machine: &str, port: u16) -> PortCloseOut {
    let removed = lock(&inner.forwards.live).remove(&(machine.to_owned(), port));
    let closed = removed.is_some_and(|mut l| {
        let running = matches!(l.child.try_wait(), Ok(None));
        inner.forwards.end(&mut l.child);
        running
    });
    PortCloseOut { machine: machine.to_owned(), port, closed }
}

/// How many session events the watcher may fall behind by before it checks every owner instead.
const WATCH_QUEUE: usize = 1024;

/// Closes forwards as the sessions they were opened for end, until the daemon stops and its event hub ends the
/// subscription. The hub relays every linked machine's session events, so a session on another machine counts the same.
pub(crate) fn watch_sessions(inner: &Arc<Inner>) {
    let subscription = inner.state().hub.subscribe(vec![Topic::Sessions], WATCH_QUEUE);
    let reach = Arc::downgrade(inner);
    let spawned = std::thread::Builder::new().name("forward-sessions".into()).spawn(move || {
        while let Ok(line) = subscription.rx.recv() {
            let Some(inner) = reach.upgrade() else { return }; // A full queue dropped events this thread never saw, and a machine's snapshot (on a new link, or as `missed`)
            // stands for events its link lost.
            if subscription.behind.swap(false, Ordering::SeqCst) || line["method"] != "event" {
                recheck_owners(&inner);
            } else if let Some(owner) = serde_json::from_value::<Event>(line["params"].clone()).ok().and_then(|event| ended_session(&event)) {
                inner.forwards.session_ended(&owner);
            }
        }
    });
    if let Err(e) = spawned {
        tracing::error!(error = %e, "cannot watch sessions for their forwards: a forward stays open after its session ends");
    }
}

/// The session (`machine/id`) a session event says ended: deleted, or now in a state that runs nothing.
fn ended_session(event: &Event) -> Option<String> {
    let kind = event.kind.as_str();
    let data = &event.data;
    let ended = kind == "session.deleted" || (kind.starts_with("session.") && data["state"].as_str().is_some_and(|s| !runs(s)));
    if !ended {
        return None;
    }
    let id = data["id"].as_str().filter(|id| !id.is_empty())?;
    // A relayed event's id already names its machine (`box/s-1`); this daemon's own are bare.
    Some(if id.contains('/') { id.to_owned() } else { format!("{}/{id}", event.machine) })
}

/// Whether a session in `state` holds or will hold terminals: a creating session's forward waits for it to start.
fn runs(state: &str) -> bool {
    matches!(state, "active" | "creating")
}

/// Asks after every session a forward was opened for, and closes the forwards of those that ended. A machine that
/// does not answer keeps its forwards: only an answer that the session ended closes one.
fn recheck_owners(inner: &Arc<Inner>) {
    for owner in inner.forwards.owners() {
        let reference = owner.strip_prefix("local/").unwrap_or(&owner);
        let ended = match crate::call(inner, None, "session.show", json!({ "session": reference })) {
            Ok(view) => view["state"].as_str().is_some_and(|s| !runs(s)),
            Err(e) => e.data.kind == ErrorKind::NotFound,
        };
        if ended {
            inner.forwards.session_ended(&owner);
        }
    }
}

pub(crate) fn port_handlers(router: &mut Router) {
    router.bind_free::<PortForward>(|inner, caller, input| forward(inner, caller, input));
    router.bind_free::<PortList>(|inner, _, input| Ok(PortListOut { forwards: list(inner, input.machine.as_deref()) }));
    router.bind_free::<PortClose>(|inner, _, input| Ok(close(inner, &input.machine, input.port)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kill_now_ends_every_ssh_without_the_live_lock() {
        let forwards = Forwards::default();
        // A long-running stand-in for ssh that every OS has.
        let mut child = if cfg!(windows) { spawn::spawn(Command::new("ping").args(["-n", "60", "127.0.0.1"]).stdout(Stdio::null())) } else { spawn::spawn(Command::new("sleep").arg("60")) }.unwrap();
        forwards.spawned(&child, 1);
        let _held = lock(&forwards.live);
        forwards.kill_now();
        let status = child.wait().unwrap();
        assert!(!status.success(), "sleep was killed, not left to run: {status}");
    }
}
