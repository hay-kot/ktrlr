//! Ports of other machines forwarded to this computer (`port.*`). Each forward
//! is an `ssh -N -L` this daemon runs to the machine's ssh target, from the
//! desktop: machines never reach each other (#165). Forwards are this
//! daemon's processes, so they end with it and are never stored.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ktrlr_kernel::Timestamp;
use ktrlr_ops::core::ports::{PortClose, PortCloseOut, PortForward, PortForwardIn, PortForwardView, PortList, PortListOut};
use ktrlr_proto::{ErrorKind, RpcError};

use crate::{Inner, Router, lock};

/// How long ssh gets to log in and start listening.
const READY_WITHIN: Duration = Duration::from_secs(15);
/// What is kept of ssh's stderr, for the error when it ends.
const STDERR_KEEP: usize = 4096;

#[derive(Default)]
pub(crate) struct Forwards {
    live: Mutex<BTreeMap<(String, u16), Live>>,
    /// Every forward ssh not yet reaped, also one still logging in, for [`Forwards::kill_now`].
    pids: Mutex<BTreeSet<u32>>,
}

struct Live {
    child: Child,
    local_port: u16,
    started_at: Timestamp,
}

impl Live {
    fn view(&self, machine: &str, port: u16) -> PortForwardView {
        PortForwardView { machine: machine.to_owned(), port, local_port: self.local_port, url: format!("http://127.0.0.1:{}", self.local_port), started_at: self.started_at }
    }
}

impl Forwards {
    /// Drops forwards whose ssh ended (the machine went away, its network dropped).
    fn reap(&self, live: &mut BTreeMap<(String, u16), Live>) {
        live.retain(|_, l| {
            let running = matches!(l.child.try_wait(), Ok(None));
            if !running {
                lock(&self.pids).remove(&l.child.id());
            }
            running
        });
    }

    pub(crate) fn close_all(&self) {
        for (_, mut l) in std::mem::take(&mut *lock(&self.live)) {
            self.end(&mut l.child);
        }
    }

    /// Kills every forward ssh without waiting or taking the `live` lock: the exit path runs it
    /// before `process::exit`, which skips `Drop`, while a stuck stop may hold anything.
    pub(crate) fn kill_now(&self) {
        let pids = self.pids.lock().unwrap_or_else(|e| e.into_inner());
        for &pid in pids.iter() {
            kill(pid);
        }
    }

    fn spawned(&self, child: &Child) {
        lock(&self.pids).insert(child.id());
    }

    fn end(&self, child: &mut Child) {
        let _ = child.kill();
        let _ = child.wait();
        lock(&self.pids).remove(&child.id());
    }
}

/// The pid is a child this daemon has not reaped yet, so it cannot name another process.
#[cfg(unix)]
fn kill(pid: u32) {
    if let Ok(pid) = libc::pid_t::try_from(pid) {
        // SAFETY: kill only sends a signal.
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }
}

#[cfg(not(unix))]
fn kill(_pid: u32) {}

impl Drop for Forwards {
    fn drop(&mut self) {
        self.close_all();
    }
}

fn free_here(port: u16) -> bool {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
}

fn any_free_port() -> Result<u16, RpcError> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("no free port on this computer: {e}")))?;
    listener.local_addr().map(|a| a.port()).map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))
}

fn forward(inner: &Arc<Inner>, input: PortForwardIn) -> Result<PortForwardView, RpcError> {
    let key = (input.machine.clone(), input.port);
    {
        let mut live = lock(&inner.forwards.live);
        inner.forwards.reap(&mut live);
        if let Some(existing) = live.get(&key) {
            return match input.local_port {
                Some(wanted) if wanted != existing.local_port => {
                    Err(RpcError::new(ErrorKind::Conflict, format!("{}:{} is already forwarded to 127.0.0.1:{}", input.machine, input.port, existing.local_port))
                        .hint(format!("ktrl port close {} {} first", input.machine, input.port)))
                }
                _ => Ok(existing.view(&input.machine, input.port)),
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
    forwards.spawned(&child);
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
    if let Some(existing) = live.get(&key) {
        // Another call forwarded the same port while this one waited for ssh: keep that one.
        forwards.end(&mut child);
        return Ok(existing.view(&input.machine, input.port));
    }
    let entry = Live { child, local_port, started_at: Timestamp::now() };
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

pub(crate) fn port_handlers(router: &mut Router) {
    router.bind_free::<PortForward>(|inner, _, input| forward(inner, input));
    router.bind_free::<PortList>(|inner, _, input| Ok(PortListOut { forwards: list(inner, input.machine.as_deref()) }));
    router.bind_free::<PortClose>(|inner, _, input| Ok(close(inner, &input.machine, input.port)));
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn kill_now_ends_every_ssh_without_the_live_lock() {
        let forwards = Forwards::default();
        let mut child = Command::new("sleep").arg("60").spawn().unwrap();
        forwards.spawned(&child);
        let _held = lock(&forwards.live);
        forwards.kill_now();
        let status = child.wait().unwrap();
        assert!(!status.success(), "sleep was killed, not left to run: {status}");
    }
}
