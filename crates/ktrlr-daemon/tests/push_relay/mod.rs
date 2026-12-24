//! A fake push relay, a phone that opens notes and a core the test feeds: what the push tests of the daemon and of `ktrl` share.

// Two test binaries share this, and neither uses all of it.
#![allow(dead_code)]

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use core_client::types::{KeysResult, Labels, ReadResult, RunSpec, SendOptions, SendResult, Status, Terminal};
use core_client::watch::{Change, Event, EventKind};
use ktrlr_daemon::{ChangeStream, Terminals};
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::{Value, json};

pub const KEY: [u8; 32] = [42; 32];

pub fn key() -> String {
    STANDARD.encode(KEY)
}

/// The note of a send, opened as the phone opens it.
pub fn open(note: &str) -> Value {
    let sealed = STANDARD.decode(note).unwrap();
    let (nonce, rest) = sealed.split_at(12);
    let mut rest = rest.to_vec();
    let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &KEY).unwrap());
    let plain = key.open_in_place(Nonce::try_assume_unique_for_key(nonce).unwrap(), Aad::from(b"ktrlr-push-1"), &mut rest).expect("the note opens with the phone's key");
    serde_json::from_slice(plain).unwrap()
}

#[derive(Default)]
struct Script {
    seen: Vec<Value>,
    /// Status, body and `Retry-After` of the next sends; after them, 200.
    answers: VecDeque<(u16, String, Option<u64>)>,
    held: bool,
}

/// `POST /push/send` on 127.0.0.1.
#[derive(Clone)]
pub struct Relay {
    pub url: String,
    script: Arc<(Mutex<Script>, Condvar)>,
}

impl Relay {
    pub fn start() -> Relay {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let relay = Relay { url: format!("http://{}/push", listener.local_addr().unwrap()), script: Arc::default() };
        let script = relay.script.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let script = script.clone();
                std::thread::spawn(move || answer(stream, &script));
            }
        });
        relay
    }

    pub fn answer_next(&self, status: u16, error: &str, retry_after: Option<u64>) {
        self.script.0.lock().unwrap().answers.push_back((status, json!({ "error": error }).to_string(), retry_after));
    }

    /// Takes each send and does not answer until `release`.
    pub fn hold(&self) {
        self.script.0.lock().unwrap().held = true;
    }

    pub fn release(&self) {
        self.script.0.lock().unwrap().held = false;
        self.script.1.notify_all();
    }

    /// The bodies of the sends so far.
    pub fn sends(&self) -> Vec<Value> {
        self.script.0.lock().unwrap().seen.clone()
    }

    /// The opened notes of the sends so far.
    pub fn notes(&self) -> Vec<Value> {
        self.sends().iter().map(|send| open(send["note"].as_str().unwrap())).collect()
    }
}

fn answer(stream: TcpStream, script: &(Mutex<Script>, Condvar)) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap();
        }
        if line == "\r\n" {
            break;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let (status, body, retry_after) = {
        let mut held = script.0.lock().unwrap();
        held.seen.push(serde_json::from_slice(&body).unwrap());
        let next = held.answers.pop_front().unwrap_or((200, json!({"sent": true}).to_string(), None));
        drop(script.1.wait_while(held, |script| script.held).unwrap());
        next
    };
    let retry_after = retry_after.map_or_else(String::new, |secs| format!("retry-after: {secs}\r\n"));
    let mut stream = stream;
    let _ = write!(stream, "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\n{retry_after}content-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
}

/// The push clock of a test's daemon.
#[derive(Clone)]
pub struct Clock(Arc<AtomicI64>);

impl Default for Clock {
    fn default() -> Self {
        Clock(Arc::new(AtomicI64::new(1_800_000_000_000)))
    }
}

impl Clock {
    pub fn advance(&self, ms: i64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }

    pub fn reader(&self) -> ktrlr_daemon::PushClock {
        let now = self.0.clone();
        Arc::new(move || now.load(Ordering::SeqCst))
    }
}

/// A core in memory: it holds the terminals the test names and reports the statuses the test sends.
#[derive(Default)]
pub struct Core {
    terminals: Mutex<Vec<Terminal>>,
    watchers: Mutex<Vec<Sender<Vec<Change>>>>,
    refuses: AtomicBool,
}

struct Stream(Receiver<Vec<Change>>);

impl ChangeStream for Stream {
    fn next(&mut self) -> Vec<Change> {
        self.0.recv().unwrap_or_else(|_| vec![Change::Closed])
    }
}

impl Core {
    /// Adds a live agent terminal of `session` before the daemon looks. `box/t7` is one core forwards from a linked machine.
    pub fn agent(&self, address: &str, session: &str) {
        let labels = [("ktrlr.session", session), ("ktrlr.role", "agent"), ("ktrlr.terminal", "claude")];
        let labels = labels.into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
        self.terminals.lock().unwrap().push(Terminal { address: address.to_owned(), state: "live".into(), labels, ..Terminal::default() });
    }

    pub fn status(&self, address: &str, state: &str) {
        let status = Status { state: state.into(), ..Status::default() };
        if let Some(terminal) = self.terminals.lock().unwrap().iter_mut().find(|t| t.address == address) {
            terminal.status = Some(status.clone());
        }
        let kind = EventKind::Status { status: Some(status), records: Default::default(), reported: true, status_ms: None };
        self.report(address, kind);
    }

    /// An agent terminal that appears while the daemon watches.
    pub fn appear(&self, address: &str, session: &str) {
        self.agent(address, session);
        let terminal = self.terminals.lock().unwrap().last().cloned().expect("just added");
        self.report(address, EventKind::Created(terminal));
    }

    /// Core stops listing the terminal, as when its machine goes offline.
    pub fn leave(&self, address: &str) {
        self.terminals.lock().unwrap().retain(|t| t.address != address);
        self.report(address, EventKind::Removed);
    }

    fn report(&self, address: &str, kind: EventKind) {
        let change = vec![Change::Event(Event { seq: 1, terminal: address.to_owned(), kind })];
        self.watchers.lock().unwrap().retain(|w| w.send(change.clone()).is_ok());
    }

    pub fn watched(&self) -> bool {
        !self.watchers.lock().unwrap().is_empty()
    }

    /// Starts no terminal from now on.
    pub fn refuse(&self) {
        self.refuses.store(true, Ordering::SeqCst);
    }

    /// Ends the watches, so the daemon that holds this core can drop.
    pub fn close(&self) {
        self.watchers.lock().unwrap().clear();
    }
}

fn missing(terminal: &str) -> RpcError {
    RpcError::new(ErrorKind::NotFound, format!("no terminal {terminal}"))
}

impl Terminals for Core {
    fn run(&self, spec: &RunSpec) -> Result<String, RpcError> {
        if self.refuses.load(Ordering::SeqCst) {
            return Err(RpcError::new(ErrorKind::Internal, "no terminal starts"));
        }
        let mut terminals = self.terminals.lock().unwrap();
        let address = format!("t{}", terminals.len() + 1);
        let terminal =
            Terminal { address: address.clone(), state: "live".into(), cwd: spec.cwd.clone().unwrap_or_default(), argv: spec.argv.clone(), labels: spec.labels.clone(), ..Terminal::default() };
        terminals.push(terminal.clone());
        drop(terminals);
        self.report(&address, EventKind::Created(terminal));
        Ok(address)
    }

    fn list(&self, labels: &Labels, all: bool) -> Result<Vec<Terminal>, RpcError> {
        let terminals = self.terminals.lock().unwrap();
        Ok(terminals.iter().filter(|t| (all || t.state == "live") && labels.iter().all(|(k, v)| t.labels.get(k) == Some(v))).cloned().collect())
    }

    fn read(&self, terminal: &str, _: usize) -> Result<ReadResult, RpcError> {
        Err(missing(terminal))
    }

    fn send(&self, terminal: &str, _: &str, _: &SendOptions) -> Result<SendResult, RpcError> {
        Err(missing(terminal))
    }

    fn keys(&self, terminal: &str, _: &[&str]) -> Result<KeysResult, RpcError> {
        Err(missing(terminal))
    }

    fn kill(&self, terminal: &str) -> Result<(), RpcError> {
        self.terminals.lock().unwrap().retain(|t| t.address != terminal);
        Ok(())
    }

    fn label(&self, _: &str, _: &Labels) -> Result<(), RpcError> {
        Ok(())
    }

    fn watch(&self) -> Result<Box<dyn ChangeStream>, RpcError> {
        let (tx, rx) = channel();
        tx.send(vec![Change::Snapshot(self.terminals.lock().unwrap().clone())]).ok();
        self.watchers.lock().unwrap().push(tx);
        Ok(Box::new(Stream(rx)))
    }
}
