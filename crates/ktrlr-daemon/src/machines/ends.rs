//! A connection of its own for the calls that end something on a machine. The call stream carries one call at a time, so a stop sent over it
//! would wait for whatever is open there, such as a switch whose core does not answer.
//!
//! The link never depends on this connection. It opens beside a link that is up, and without it ends go over the call stream. A machine whose
//! key wants a touch for each login may never let it in, so a connection that does not open is not tried again before the next link.

use std::sync::{Arc, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ktrlr_proto::surface::Surface;
use serde_json::Value;

use super::conn::Conn;
use super::link::{Wake, Woken, failure_of};
use super::queue::{Inbox, queue};
use super::relay::{Input, Line, Relay, Stream, hello};
use crate::config::LinkConfig;
use crate::{Inner, lock};

/// The calls this connection carries. Each may overtake a call that is still open, as it can on the machine itself.
/// A call that still waits in the hub would come after it, so `Conn::go_ahead` fails the ones that would undo it.
pub(super) const ENDS: &[&str] = &["session.stop", "session.recycle", "session.delete", "conversation.close", "conversation.interrupt"];

/// Calls that give an agent something to do.
const WORK: &[&str] = &["conversation.send", "conversation.shell", "conversation.queue", "conversation.queue_send", "session.send", "review.send"];
/// Calls that bring an agent back.
const AGENT_STARTS: &[&str] = &["conversation.switch", "conversation.new"];
/// Calls that start a session's terminals again.
const SESSION_STARTS: &[&str] = &["session.open", "session.start", "session.switch"];

/// Whether `method` undoes `end` when the machine gets it after the end. `names` are what a call can name the ended session by.
pub(super) fn undoes(method: &str, params: &Value, end: &str, end_params: &Value, names: &[String]) -> bool {
    let kinds: &[&[&str]] = match end {
        "conversation.interrupt" => &[WORK],
        "conversation.close" => &[WORK, AGENT_STARTS],
        _ => &[WORK, AGENT_STARTS, SESSION_STARTS],
    };
    let agent = |params: &Value| ["agent", "terminal"].iter().find_map(|field| params[field].as_str().map(str::to_owned));
    let other_agent = end.starts_with("conversation.") && agent(params).zip(agent(end_params)).is_some_and(|(one, other)| one != other);
    // A review can go to another session than the one it is of.
    let session = params["to"].as_str().or(params["session"].as_str()).map(own_name);
    kinds.iter().any(|kind| kind.contains(&method)) && session.is_some_and(|session| names.iter().any(|name| name == session)) && !other_agent
}

/// `reference` without the `local/` that the hub forwards it with.
fn own_name(reference: &str) -> &str {
    reference.strip_prefix("local/").unwrap_or(reference)
}

/// The id, name and slug of the session that `reference` names, from the hub's copy of the machine's `sessions`.
pub(super) fn names_of(reference: &str, sessions: &[Value]) -> Vec<String> {
    let reference = own_name(reference);
    let mut names = vec![reference.to_owned()];
    for session in sessions {
        let id = session["id"].as_str().map(|id| id.rsplit('/').next().unwrap_or(id));
        let own = [id, session["name"].as_str(), session["slug"].as_str()];
        if own.contains(&Some(reference)) {
            names.extend(own.into_iter().flatten().map(str::to_owned));
        }
    }
    names
}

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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn an_end_stops_only_the_waiting_calls_that_would_undo_it() {
        let claude = json!({ "session": "local/s-1", "agent": "claude" });
        let undone = |method: &str, params: &Value, end: &str| undoes(method, params, end, &claude, &["s-1".to_owned(), "Fix the menu".to_owned()]);
        assert!(undone("conversation.send", &claude, "conversation.interrupt"));
        assert!(undone("conversation.send", &json!({ "session": "local/s-1", "terminal": "claude" }), "conversation.interrupt"));
        assert!(undone("conversation.send", &json!({ "session": "local/s-1" }), "conversation.interrupt"), "it names no agent, so it can be this one");
        assert!(!undone("conversation.send", &json!({ "session": "local/s-1", "agent": "pi" }), "conversation.interrupt"));
        assert!(!undone("conversation.send", &json!({ "session": "local/s-2", "agent": "claude" }), "session.stop"));
        assert!(!undone("conversation.switch", &claude, "conversation.interrupt"));
        assert!(undone("conversation.switch", &claude, "conversation.close"));
        assert!(!undone("session.open", &json!({ "session": "local/s-1", "terminal": "shell" }), "conversation.close"));
        for end in ["session.stop", "session.recycle", "session.delete"] {
            assert!(undone("session.open", &json!({ "session": "local/s-1", "terminal": "shell" }), end));
            assert!(undone("conversation.send", &json!({ "session": "local/s-1", "agent": "pi" }), end));
        }
        assert!(!undone("session.show", &claude, "session.delete"));
        assert!(undone("conversation.send", &json!({ "session": "local/Fix the menu" }), "session.stop"));
        assert!(undone("review.send", &json!({ "session": "local/s-1" }), "conversation.interrupt"));
        assert!(undone("review.send", &json!({ "session": "local/s-2", "to": "local/s-1" }), "conversation.interrupt"));
        assert!(!undone("review.send", &json!({ "session": "local/s-1", "to": "local/s-2" }), "conversation.interrupt"));
    }

    #[test]
    fn a_session_goes_by_its_id_its_name_and_its_slug() {
        let sessions = [json!({ "id": "box/s-1", "name": "fix/menu", "slug": "fix-menu" }), json!({ "id": "box/s-2", "name": "Other", "slug": "other" })];
        for reference in ["local/s-1", "local/fix/menu", "local/fix-menu"] {
            let names = names_of(reference, &sessions);
            assert!(["s-1", "fix/menu", "fix-menu"].iter().all(|name| names.iter().any(|n| n == name)), "{reference}: {names:?}");
            assert!(!names.iter().any(|name| name == "s-2"), "{names:?}");
        }
        assert_eq!(names_of("local/s-9", &sessions), ["s-9"], "a session the hub has no copy of");
    }
}
