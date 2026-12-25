//! A connection of its own for the calls that end something on a machine. The call stream carries one call at a time, so a stop sent over it
//! would wait for whatever is open there, such as a switch whose core does not answer.
//!
//! The link never depends on this connection. It opens beside a link that is up, and without it ends go over the call stream. A machine whose
//! key wants a touch for each login may never let it in, so a connection that does not open is not tried again before the next link.

use std::sync::{Arc, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ktrlr_proto::surface::Surface;

use super::conn::Conn;
use super::link::{Wake, Woken, failure_of};
use super::queue::{Inbox, queue};
use super::relay::{Input, Line, Relay, Stream, hello};
use crate::config::LinkConfig;
use crate::{Inner, lock};

/// The calls this connection carries. Each may overtake a call that is still open, as it can on the machine itself.
pub(super) const ENDS: &[&str] = &["session.stop", "session.recycle", "session.delete", "conversation.close", "conversation.interrupt"];

/// A connection that was open this long before it broke was a working one, so its end starts a new run of failures.
const LIVED: Duration = Duration::from_secs(60);

/// The machine that the link reached, and how.
pub(super) struct Peer {
    pub(super) name: String,
    pub(super) argv: Vec<String>,
    pub(super) link: LinkConfig,
    pub(super) machine_id: String,
    pub(super) surface: Option<Arc<Surface>>,
    pub(super) version: String,
}

/// Keeps the connection open until it is dropped.
pub(super) struct Ends {
    wake: Arc<Wake>,
    thread: Option<JoinHandle<()>>,
}

impl Ends {
    pub(super) fn open(weak: &Weak<Inner>, peer: Peer) -> Ends {
        let wake = Arc::new(Wake::default());
        let (weak, stop) = (Weak::clone(weak), Arc::clone(&wake));
        let thread = std::thread::Builder::new().name("ktrl-link-ends".into()).spawn(move || run(&weak, &peer, &stop));
        let thread = thread.inspect_err(|e| tracing::warn!("cannot start the thread for a machine's ends: {e}")).ok();
        Ends { wake, thread }
    }
}

impl Drop for Ends {
    fn drop(&mut self) {
        self.wake.stop();
        // Its transport must be gone when the link is.
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(weak: &Weak<Inner>, peer: &Peer, wake: &Wake) {
    let mut breaks = 0usize;
    loop {
        let (conn, inbox) = match connect(peer, wake) {
            Ok(open) => open,
            Err(_) if wake.stopped() => return,
            Err(why) => {
                tracing::warn!(machine = %peer.name, "cannot open a connection for ends, so a stop waits behind other calls to the machine: {why}");
                return;
            }
        };
        let opened = Instant::now();
        {
            let Some(inner) = weak.upgrade() else { return };
            lock(&inner.machines.ends).insert(peer.name.clone(), Arc::clone(&conn));
        }
        tracing::info!(machine = %peer.name, "the connection for ends is open");
        deliver_until_it_ends(&conn, &inbox, wake);
        conn.close();
        if let Some(inner) = weak.upgrade() {
            let mut ends = lock(&inner.machines.ends);
            if ends.get(&peer.name).is_some_and(|held| Arc::ptr_eq(held, &conn)) {
                ends.remove(&peer.name);
            }
        }
        if wake.stopped() {
            return;
        }
        if opened.elapsed() >= LIVED {
            breaks = 0;
        }
        tracing::info!(machine = %peer.name, "the connection for ends broke; opening it again");
        if matches!(wake.wait(Some(peer.link.backoff(breaks))), Woken::Stopped) {
            return;
        }
        breaks += 1;
    }
}

fn connect(peer: &Peer, wake: &Wake) -> Result<(Arc<Conn>, Inbox), String> {
    let (tx, inbox) = queue();
    let relay = Relay::spawn(&peer.argv, Stream::Call, tx).map_err(|e| e.to_string())?;
    let greeting = hello(&relay, &inbox, peer.link.connect(), peer.link.write(), &|| wake.stopped()).map_err(|e| failure_of(e, &relay).error)?;
    if greeting.result.machine_id != peer.machine_id {
        return Err("it reached another daemon than the link".to_owned());
    }
    Ok((Conn::closing_on_silence(&peer.name, relay, peer.surface.clone(), peer.version.clone()), inbox))
}

fn deliver_until_it_ends(conn: &Conn, inbox: &Inbox, wake: &Wake) {
    while !wake.stopped() && !conn.is_closed() {
        match inbox.recv_timeout(Duration::from_millis(100)) {
            Ok(Input { line: Line::Text(text), .. }) => conn.deliver(&text),
            Ok(Input { line: Line::Eof, .. }) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}
