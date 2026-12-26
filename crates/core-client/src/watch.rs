//! A filtered, typed view of `events.subscribe`, and a label-keyed status index
//! on top of it. Neither knows what runs in the terminals: the caller chooses
//! the label key, and status words reach it as the program sent them.

use crate::lines::{LineBuffer, Notice, notice};
use crate::types::{Labels, Status, Terminal};
use crate::{Core, Stream};
use anyhow::{Result, anyhow};
use async_channel::{Receiver, TryRecvError};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

/// Which terminals a subscription covers. The core matches labels by exact value.
#[derive(Clone, Debug, Default)]
pub struct Filter {
    pub labels: Labels,
    pub terminal: Option<String>,
}

// Changes are short-lived values handed straight to the caller; boxing `Event` would only add noise.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// The terminals that match: first from `Core::watch`, and again after the core
    /// dropped events (`missed`).
    Snapshot(Vec<Terminal>),
    Event(Event),
    /// The stream ended or the core was lost: watch again.
    Closed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub seq: u64,
    pub terminal: String,
    pub kind: EventKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum EventKind {
    Created(Terminal),
    Restarted(Terminal),
    Status {
        status: Option<Status>,
        records: BTreeMap<String, Status>,
        reported: bool,
        status_ms: Option<u64>,
    },
    Turn {
        turn: u64,
    },
    Title {
        title: String,
    },
    /// `record` is the whole terminal after the change.
    Labels {
        labels: Labels,
        record: Option<Terminal>,
    },
    Finished {
        exit_code: Option<i32>,
        reason: Option<String>,
    },
    Lost,
    Removed,
    /// `doc`, `size`, `keep`, `foreground` and any kind a newer core adds.
    Other {
        kind: String,
        data: Value,
    },
}

/// One `events.subscribe` channel. It credits the core for every chunk it reads
/// and detaches when dropped.
pub struct Watch {
    core: Arc<Core>,
    channel: u32,
    stream: Receiver<Stream>,
    lines: LineBuffer,
    seq: u64,
    closed: bool,
    pending: VecDeque<Change>,
}

impl Watch {
    pub(crate) fn new(core: Arc<Core>, channel: u32, stream: Receiver<Stream>, subscribed: &Value) -> Result<Self> {
        let terminals = subscribed.get("terminals").ok_or_else(|| anyhow!("events.subscribe returned no snapshot"))?;
        Ok(Self {
            core,
            channel,
            stream,
            lines: LineBuffer::default(),
            seq: subscribed["seq"].as_u64().unwrap_or(0),
            closed: false,
            pending: VecDeque::from([Change::Snapshot(terminals_of(terminals))]),
        })
    }

    /// Waits for at least one change. After `Closed` it returns `Closed` again.
    pub async fn next(&mut self) -> Vec<Change> {
        loop {
            if let Some(changes) = self.ready() {
                return changes;
            }
            match self.stream.recv().await {
                Ok(item) => self.absorb(item),
                Err(_) => self.close(),
            }
        }
    }

    /// `next` for a caller that is not async.
    pub fn next_blocking(&mut self) -> Vec<Change> {
        loop {
            if let Some(changes) = self.ready() {
                return changes;
            }
            match self.stream.recv_blocking() {
                Ok(item) => self.absorb(item),
                Err(_) => self.close(),
            }
        }
    }

    /// The changes that already arrived. Never waits.
    pub fn try_next(&mut self) -> Vec<Change> {
        self.drain_stream();
        self.pending.drain(..).collect()
    }

    fn ready(&mut self) -> Option<Vec<Change>> {
        self.drain_stream();
        if self.pending.is_empty() && self.closed {
            return Some(vec![Change::Closed]);
        }
        (!self.pending.is_empty()).then(|| self.pending.drain(..).collect())
    }

    fn drain_stream(&mut self) {
        while !self.closed {
            match self.stream.try_recv() {
                Ok(item) => self.absorb(item),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Closed) => self.close(),
            }
        }
    }

    fn close(&mut self) {
        if !self.closed {
            self.closed = true;
            self.pending.push_back(Change::Closed);
        }
    }

    fn absorb(&mut self, item: Stream) {
        match item {
            Stream::Data(bytes) => {
                self.core.credit(self.channel, bytes.len());
                for line in self.lines.push(&bytes) {
                    self.apply(&line);
                }
            }
            Stream::SizeControl { .. } => {}
            Stream::Closed(_) | Stream::Lost => self.close(),
        }
    }

    fn apply(&mut self, line: &Value) {
        match notice(line) {
            Some(Notice::Missed { seq, terminals }) => {
                self.seq = seq.unwrap_or(self.seq);
                self.pending.push_back(Change::Snapshot(terminals_of(terminals)));
            }
            Some(Notice::Event { seq, kind, terminal, data }) if seq.is_none_or(|seq| seq > self.seq) => {
                self.seq = seq.unwrap_or(self.seq);
                let terminal = terminal.as_str().unwrap_or_default().to_owned();
                let mut kind = event_kind(kind, data);
                // Core's label delta has no status or reported bit. Read the terminal before treating
                // a login label as its startup status, in case the agent just started to report.
                if let EventKind::Labels { labels, record } = &mut kind
                    && record.is_none()
                    && labels.contains_key(crate::startup::LOGIN_LABEL)
                {
                    *record = self.core.call("terminal.get", serde_json::json!({"terminal": terminal})).ok().and_then(|value| serde_json::from_value(value).ok());
                }
                self.pending.push_back(Change::Event(Event { seq: self.seq, terminal, kind }));
            }
            _ => {}
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if !self.closed {
            self.core.detach(self.channel);
        }
    }
}

fn terminals_of(value: &Value) -> Vec<Terminal> {
    value.as_array().into_iter().flatten().filter_map(|t| serde_json::from_value(t.clone()).ok()).collect()
}

fn event_kind(kind: &str, data: &Value) -> EventKind {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct StatusData {
        status: Option<Status>,
        records: BTreeMap<String, Status>,
        reported: bool,
        status_ms: Option<u64>,
    }
    let other = || EventKind::Other { kind: kind.to_owned(), data: data.clone() };
    let terminal = || serde_json::from_value::<Terminal>(data.clone()).ok();
    match kind {
        "created" => terminal().map_or_else(other, EventKind::Created),
        "restarted" => terminal().map_or_else(other, EventKind::Restarted),
        "status" => {
            let StatusData { status, records, reported, status_ms } = serde_json::from_value(data.clone()).unwrap_or_default();
            EventKind::Status { status, records, reported, status_ms }
        }
        "turn" => EventKind::Turn { turn: data["turn"].as_u64().unwrap_or(0) },
        "title" => EventKind::Title { title: data["title"].as_str().unwrap_or_default().to_owned() },
        "labels" => EventKind::Labels { labels: serde_json::from_value(data["labels"].clone()).unwrap_or_default(), record: data.get("record").and_then(|r| serde_json::from_value(r.clone()).ok()) },
        "finished" => EventKind::Finished { exit_code: data["exit_code"].as_i64().and_then(|c| i32::try_from(c).ok()), reason: data["reason"].as_str().map(str::to_owned) },
        "lost" => EventKind::Lost,
        "removed" => EventKind::Removed,
        _ => other(),
    }
}

/// A status change of one terminal that carries the board's label key.
#[derive(Clone, Debug, PartialEq)]
pub struct StatusChange {
    /// The terminal's value for the key.
    pub value: String,
    pub address: String,
    /// The status now. `None` when the terminal left the board (label removed,
    /// finished or removed) or never reported one.
    pub status: Option<Status>,
}

/// The terminals that carry one of the board's label keys, grouped by that label's value, with
/// their status changes. The caller picks the keys; the board has no default. A terminal's value
/// comes from the first key it carries, so the keys are in priority order.
pub struct StatusBoard {
    keys: Vec<String>,
    terminals: BTreeMap<String, Terminal>,
    /// Terminals whose program ended. Core keeps a kept terminal's record and still relabels it (a client marks it
    /// seen), and a `labels` event carries no state: without this, that event would put the ended terminal back.
    ended: BTreeSet<String>,
}

fn same_report(a: &Option<Status>, b: &Option<Status>) -> bool {
    let fields = |s: &Option<Status>| s.as_ref().map(|s| (s.state.clone(), s.kind.clone(), s.msg.clone()));
    fields(a) == fields(b)
}

/// A free function so a caller can read it while it holds a mutable borrow of the board's terminals.
fn first_value<'a>(keys: &[String], terminal: &'a Terminal) -> Option<&'a String> {
    keys.iter().find_map(|key| terminal.labels.get(key))
}

impl StatusBoard {
    pub fn new(key: &str) -> Self {
        Self::with_keys(&[key])
    }

    /// A board of the terminals that carry any of `keys`.
    pub fn with_keys(keys: &[&str]) -> Self {
        Self { keys: keys.iter().map(|k| (*k).to_owned()).collect(), terminals: BTreeMap::new(), ended: BTreeSet::new() }
    }

    fn value_of<'a>(&self, terminal: &'a Terminal) -> Option<&'a String> {
        first_value(&self.keys, terminal)
    }

    /// Status changes for terminals with the key: a new status word, kind or msg, the
    /// terminal gaining the key (with its current status), or leaving (status `None`).
    pub fn apply(&mut self, change: &Change) -> Vec<StatusChange> {
        let mut out = Vec::new();
        match change {
            Change::Snapshot(terminals) => {
                self.ended = terminals.iter().filter(|t| !t.is_live()).map(|t| t.address.clone()).collect();
                let fresh: Vec<&Terminal> = terminals.iter().filter(|t| self.value_of(t).is_some() && t.is_live()).collect();
                let gone: Vec<String> = self.terminals.keys().filter(|a| !fresh.iter().any(|t| &t.address == *a)).cloned().collect();
                for address in gone {
                    self.remove(&address, &mut out);
                }
                for terminal in fresh {
                    self.upsert(terminal.clone(), &mut out);
                }
            }
            Change::Event(Event { terminal: address, kind, .. }) => match kind {
                EventKind::Created(t) | EventKind::Restarted(t) => {
                    self.ended.remove(&t.address);
                    self.replace(t.clone(), &mut out);
                }
                EventKind::Status { status, records, reported, status_ms } => {
                    if let Some(known) = self.terminals.get_mut(address) {
                        let value = first_value(&self.keys, known).cloned().unwrap_or_default();
                        let before = known.status.clone();
                        known.status = status.clone();
                        known.records = records.clone();
                        known.reported = *reported;
                        known.status_ms = *status_ms;
                        if !same_report(&before, status) {
                            out.push(StatusChange { value, address: address.clone(), status: status.clone() });
                        }
                    }
                }
                EventKind::Labels { labels, record } => {
                    let mut terminal = match (record, self.terminals.get(address)) {
                        (Some(record), _) => record.clone(),
                        (None, Some(known)) => known.clone(),
                        (None, None) => Terminal { address: address.clone(), ..Terminal::default() },
                    };
                    terminal.labels = labels.clone();
                    self.replace(terminal, &mut out);
                }
                EventKind::Finished { .. } | EventKind::Removed => {
                    self.ended.insert(address.clone());
                    self.remove(address, &mut out);
                }
                // A turn ends after its status event: the record stays current for readers, with no change to report.
                EventKind::Turn { turn } => {
                    if let Some(known) = self.terminals.get_mut(address) {
                        known.turn = *turn;
                    }
                }
                // The record stays current for readers, as for a turn: a program that ends inside its terminal changes only this.
                EventKind::Other { kind, data } if kind == "foreground" => {
                    if let Some(known) = self.terminals.get_mut(address) {
                        known.extra.insert("foreground".to_owned(), data.clone());
                    }
                }
                EventKind::Title { .. } | EventKind::Lost | EventKind::Other { .. } => {}
            },
            Change::Closed => {}
        }
        out
    }

    /// Every terminal on the board.
    pub fn all(&self) -> impl Iterator<Item = &Terminal> {
        self.terminals.values()
    }

    /// The terminals whose key label has `value`.
    pub fn terminals<'a>(&'a self, value: &'a str) -> impl Iterator<Item = &'a Terminal> {
        self.terminals.values().filter(move |t| self.value_of(t).is_some_and(|v| v == value))
    }

    /// A whole record: the terminal gains, keeps or loses the key.
    fn replace(&mut self, terminal: Terminal, out: &mut Vec<StatusChange>) {
        if self.value_of(&terminal).is_some() && terminal.is_live() && !self.ended.contains(&terminal.address) {
            self.upsert(terminal, out);
        } else {
            self.remove(&terminal.address.clone(), out);
        }
    }

    fn upsert(&mut self, terminal: Terminal, out: &mut Vec<StatusChange>) {
        let value = self.value_of(&terminal).cloned().unwrap_or_default();
        let address = terminal.address.clone();
        let status = terminal.status.clone();
        match self.terminals.insert(address.clone(), terminal) {
            None => out.push(StatusChange { value, address, status }),
            Some(old) => {
                let old_value = self.value_of(&old).cloned().unwrap_or_default();
                if old_value != value {
                    out.push(StatusChange { value: old_value, address: address.clone(), status: None });
                    out.push(StatusChange { value, address, status });
                } else if !same_report(&old.status, &status) {
                    out.push(StatusChange { value, address, status });
                }
            }
        }
    }

    fn remove(&mut self, address: &str, out: &mut Vec<StatusChange>) {
        if let Some(old) = self.terminals.remove(address) {
            out.push(StatusChange { value: self.value_of(&old).cloned().unwrap_or_default(), address: address.to_owned(), status: None });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{CREDIT, HEADER};
    use serde_json::json;
    use std::future::Future;
    use std::sync::mpsc;
    use std::task::{Context, Poll, Wake, Waker};
    use std::time::Duration;

    fn line(seq: u64, kind: &str, terminal: &str, data: Value) -> Vec<u8> {
        format!("{}\n", json!({"method": "event", "params": {"seq": seq, "type": kind, "terminal": terminal, "data": data}})).into_bytes()
    }

    fn watching(seq: u64) -> (Arc<Core>, Watch, mpsc::Receiver<Vec<u8>>) {
        let (core, frames) = Core::for_test(Value::Null);
        let core = Arc::new(core);
        let peer = core.answer_next(frames, json!({"channel": 3, "seq": seq, "terminals": [{"address": "t1", "labels": {}}]}));
        let watch = core.watch(&Filter::default()).unwrap();
        let (request, frames) = peer.join().unwrap();
        assert_eq!(request["method"], "events.subscribe");
        assert_eq!(request["params"], json!({}));
        (core, watch, frames)
    }

    fn credits(frames: &mpsc::Receiver<Vec<u8>>) -> usize {
        frames.try_iter().filter(|frame| frame[4] == CREDIT && frame.len() > HEADER).count()
    }

    fn block_on<F: Future>(future: F) -> F::Output {
        struct Unpark(std::thread::Thread);
        impl Wake for Unpark {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }
        let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
        let mut context = Context::from_waker(&waker);
        let mut future = std::pin::pin!(future);
        loop {
            if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
                return value;
            }
            std::thread::park_timeout(Duration::from_secs(5));
        }
    }

    #[test]
    fn the_first_change_is_the_snapshot_and_a_filter_reaches_the_core() {
        let (core, frames) = Core::for_test(Value::Null);
        let core = Arc::new(core);
        let peer = core.answer_next(frames, json!({"channel": 3, "seq": 4, "terminals": []}));
        let filter = Filter { labels: Labels::from([("a".into(), "b".into())]), terminal: Some("t9".into()) };
        let mut watch = core.watch(&filter).unwrap();
        assert_eq!(peer.join().unwrap().0["params"], json!({"labels": {"a": "b"}, "terminal": "t9"}));
        assert_eq!(watch.try_next(), vec![Change::Snapshot(vec![])]);
        assert_eq!(watch.try_next(), vec![]);
    }

    #[test]
    fn events_at_or_below_the_snapshot_seq_are_dropped() {
        let (core, mut watch, frames) = watching(5);
        assert!(matches!(&watch.try_next()[..], [Change::Snapshot(t)] if t[0].address == "t1"));
        let mut chunk = line(5, "title", "t1", json!({"title": "old"}));
        chunk.extend(line(6, "title", "t1", json!({"title": "new"})));
        chunk.extend(line(6, "title", "t1", json!({"title": "again"})));
        core.deliver(3, Stream::Data(chunk));
        let changes = watch.try_next();
        assert_eq!(changes, vec![Change::Event(Event { seq: 6, terminal: "t1".into(), kind: EventKind::Title { title: "new".into() } })]);
        assert_eq!(credits(&frames), 2, "the subscription credit and one for the chunk");
    }

    #[test]
    fn lines_split_across_chunks_are_credited_per_chunk() {
        let (core, mut watch, frames) = watching(0);
        watch.try_next();
        credits(&frames);
        let text = line(1, "turn", "t1", json!({"turn": 2}));
        for part in text.chunks(7) {
            core.deliver(3, Stream::Data(part.to_vec()));
        }
        assert_eq!(watch.try_next(), vec![Change::Event(Event { seq: 1, terminal: "t1".into(), kind: EventKind::Turn { turn: 2 } })]);
        assert_eq!(credits(&frames), text.chunks(7).count());
    }

    #[test]
    fn missed_becomes_a_snapshot_and_moves_the_seq_gate() {
        let (core, mut watch, _frames) = watching(0);
        watch.try_next();
        core.deliver(3, Stream::Data(line(1, "removed", "t1", json!({}))));
        let missed = json!({"method": "missed", "params": {"seq": 10, "terminals": [{"address": "t2", "labels": {"k": "v"}}]}});
        core.deliver(3, Stream::Data(format!("{missed}\n").into_bytes()));
        let mut chunk = line(10, "title", "t2", json!({"title": "stale"}));
        chunk.extend(line(11, "removed", "t2", json!({})));
        core.deliver(3, Stream::Data(chunk));
        let changes = watch.try_next();
        assert_eq!(changes.len(), 3);
        assert!(matches!(&changes[0], Change::Event(Event { kind: EventKind::Removed, .. })));
        assert!(matches!(&changes[1], Change::Snapshot(t) if t.len() == 1 && t[0].address == "t2"));
        assert!(matches!(&changes[2], Change::Event(Event { seq: 11, kind: EventKind::Removed, .. })));
    }

    #[test]
    fn event_data_becomes_typed_kinds() {
        let record = json!({"address": "t2", "state": "live", "labels": {"k": "v"}, "argv": [], "cwd": "/"});
        let cases = [
            ("created", record.clone()),
            ("status", json!({"status": {"state": "blocked", "kind": "permission", "msg": "m"}, "records": {}, "reported": true, "status_ms": 9})),
            ("labels", json!({"labels": {"k": "v"}, "record": record})),
            ("finished", json!({"reason": "exited", "exit_code": 3, "signal": null, "finished_ms": 1})),
            ("size", json!({"cols": 1, "rows": 2})),
        ];
        let kinds: Vec<EventKind> = cases.iter().map(|(kind, data)| event_kind(kind, data)).collect();
        assert!(matches!(&kinds[0], EventKind::Created(t) if t.address == "t2"));
        assert!(matches!(&kinds[1], EventKind::Status { status: Some(s), reported: true, status_ms: Some(9), .. } if s.kind.as_deref() == Some("permission")));
        assert!(matches!(&kinds[2], EventKind::Labels { labels, record: Some(r) } if labels["k"] == "v" && r.address == "t2"));
        assert_eq!(kinds[3], EventKind::Finished { exit_code: Some(3), reason: Some("exited".into()) });
        assert!(matches!(&kinds[4], EventKind::Other { kind, .. } if kind == "size"));
    }

    #[test]
    fn the_stream_ending_or_the_core_dying_closes_the_watch_for_good() {
        for end in [Stream::Closed(Value::Null), Stream::Lost] {
            let (core, mut watch, _frames) = watching(0);
            watch.try_next();
            core.deliver(3, Stream::Data(line(1, "turn", "t1", json!({"turn": 1}))));
            core.deliver(3, end);
            let changes = watch.next_blocking();
            assert_eq!(changes.len(), 2);
            assert_eq!(changes[1], Change::Closed);
            assert_eq!(watch.next_blocking(), vec![Change::Closed]);
            assert_eq!(watch.try_next(), vec![]);
        }
    }

    #[test]
    fn next_waits_for_a_change() {
        let (core, mut watch, _frames) = watching(0);
        block_on(watch.next());
        let sender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            core.deliver(3, Stream::Data(line(1, "turn", "t1", json!({"turn": 1}))));
            core
        });
        let changes = block_on(watch.next());
        assert!(matches!(&changes[..], [Change::Event(Event { seq: 1, .. })]));
        drop(sender.join().unwrap());
    }

    fn terminal(address: &str, session: Option<&str>, state: Option<(&str, Option<&str>)>) -> Terminal {
        Terminal {
            address: address.into(),
            labels: session.map(|s| ("session".to_owned(), s.to_owned())).into_iter().collect(),
            status: state.map(|(state, kind)| Status { state: state.into(), kind: kind.map(str::to_owned), ..Default::default() }),
            ..Default::default()
        }
    }

    fn event(address: &str, kind: EventKind) -> Change {
        Change::Event(Event { seq: 1, terminal: address.into(), kind })
    }

    fn status(state: &str, kind: Option<&str>, msg: Option<&str>) -> EventKind {
        let status = Status { state: state.into(), kind: kind.map(str::to_owned), msg: msg.map(str::to_owned), ..Default::default() };
        EventKind::Status { status: Some(status), records: BTreeMap::new(), reported: true, status_ms: None }
    }

    fn summary(changes: &[StatusChange]) -> Vec<(String, Option<String>)> {
        changes.iter().map(|c| (c.value.clone(), c.status.as_ref().map(|s| s.state.clone()))).collect()
    }

    fn pair(value: &str, state: Option<&str>) -> (String, Option<String>) {
        (value.into(), state.map(str::to_owned))
    }

    #[test]
    fn a_snapshot_reports_terminals_with_the_key_and_ignores_the_rest() {
        let mut board = StatusBoard::new("session");
        let changes = board.apply(&Change::Snapshot(vec![terminal("t1", Some("s1"), Some(("working", None))), terminal("t2", None, Some(("idle", None))), terminal("t3", Some("s2"), None)]));
        assert_eq!(summary(&changes), vec![pair("s1", Some("working")), pair("s2", None)]);
        assert_eq!(board.terminals("s1").count(), 1);
        assert_eq!(board.terminals("s3").count(), 0);
        let same = Change::Snapshot(vec![terminal("t1", Some("s1"), Some(("working", None))), terminal("t3", Some("s2"), None)]);
        assert_eq!(board.apply(&same), vec![], "nothing changed");
        let next = board.apply(&Change::Snapshot(vec![terminal("t3", Some("s2"), None)]));
        assert_eq!(summary(&next), vec![pair("s1", None)], "t1 is gone from the snapshot");
    }

    #[test]
    fn word_kind_and_msg_changes_report_and_other_changes_do_not() {
        let mut board = StatusBoard::new("session");
        board.apply(&Change::Snapshot(vec![terminal("t1", Some("s1"), None)]));
        assert_eq!(summary(&board.apply(&event("t1", status("working", None, None)))), vec![pair("s1", Some("working"))]);
        assert_eq!(board.apply(&event("t1", status("working", None, None))), vec![]);
        let blocked = board.apply(&event("t1", status("blocked", Some("permission"), Some("approve"))));
        assert_eq!(blocked[0].status.as_ref().unwrap().kind.as_deref(), Some("permission"));
        let other_msg = board.apply(&event("t1", status("blocked", Some("permission"), Some("approve more"))));
        assert_eq!(other_msg[0].status.as_ref().unwrap().msg.as_deref(), Some("approve more"));
        let other_kind = board.apply(&event("t1", status("blocked", Some("question"), Some("approve more"))));
        assert_eq!(other_kind.len(), 1);
        assert_eq!(board.apply(&event("t1", EventKind::Turn { turn: 4 })), vec![]);
        assert_eq!(board.terminals("s1").next().unwrap().turn, 4, "the record keeps the turn");
        let shell = json!({"pid": 7, "name": "zsh", "argv": ["/bin/zsh", "-li"], "cwd": "/"});
        assert_eq!(board.apply(&event("t1", EventKind::Other { kind: "foreground".into(), data: shell.clone() })), vec![]);
        assert_eq!(board.terminals("s1").next().unwrap().extra.get("foreground"), Some(&shell), "the record keeps what runs in front");
        assert_eq!(board.apply(&event("t9", status("working", None, None))), vec![], "a terminal without the key");
    }

    #[test]
    fn gaining_changing_and_losing_the_key_report_with_the_current_status() {
        let mut board = StatusBoard::new("session");
        board.apply(&Change::Snapshot(vec![terminal("t1", None, Some(("working", None)))]));
        let gain = board.apply(&event("t1", EventKind::Labels { labels: terminal("t1", Some("s1"), None).labels, record: Some(terminal("t1", None, Some(("working", None)))) }));
        assert_eq!(summary(&gain), vec![pair("s1", Some("working"))]);
        let moved = board.apply(&event("t1", EventKind::Labels { labels: terminal("t1", Some("s2"), None).labels, record: None }));
        assert_eq!(summary(&moved), vec![pair("s1", None), pair("s2", Some("working"))]);
        assert_eq!(board.terminals("s2").count(), 1);
        let lost = board.apply(&event("t1", EventKind::Labels { labels: Labels::new(), record: None }));
        assert_eq!(summary(&lost), vec![pair("s2", None)]);
        assert_eq!(board.terminals("s2").count(), 0);
        let created = board.apply(&event("t4", EventKind::Created(terminal("t4", Some("s3"), None))));
        assert_eq!(summary(&created), vec![pair("s3", None)]);
        let unknown = board.apply(&event("t5", EventKind::Labels { labels: terminal("t5", Some("s3"), None).labels, record: None }));
        assert_eq!(summary(&unknown), vec![pair("s3", None)]);
    }

    #[test]
    fn finished_and_removed_terminals_leave_the_board() {
        let mut board = StatusBoard::new("session");
        board.apply(&Change::Snapshot(vec![terminal("t1", Some("s1"), Some(("done", None))), terminal("t2", Some("s1"), None)]));
        let finished = board.apply(&event("t1", EventKind::Finished { exit_code: Some(0), reason: None }));
        assert_eq!(summary(&finished), vec![pair("s1", None)]);
        assert_eq!(board.apply(&event("t1", EventKind::Removed)), vec![]);
        assert_eq!(summary(&board.apply(&event("t2", EventKind::Removed))), vec![pair("s1", None)]);
        assert_eq!(board.apply(&Change::Closed), vec![]);
    }

    #[test]
    fn a_kept_terminal_that_ended_stays_off_the_board_when_it_is_relabelled_until_it_restarts() {
        let mut board = StatusBoard::new("session");
        board.apply(&event("t1", EventKind::Created(terminal("t1", Some("s1"), None))));
        board.apply(&event("t1", EventKind::Finished { exit_code: None, reason: Some("killed".into()) }));
        let seen = terminal("t1", Some("s1"), None).labels.into_iter().chain([("herdr.seen".to_owned(), "1".to_owned())]).collect();
        assert_eq!(board.apply(&event("t1", EventKind::Labels { labels: seen, record: None })), vec![]);
        let finished = Terminal { state: "finished".into(), ..terminal("t1", Some("s1"), None) };
        assert_eq!(board.apply(&event("t1", EventKind::Labels { labels: finished.labels.clone(), record: Some(finished.clone()) })), vec![]);
        assert_eq!(board.apply(&Change::Snapshot(vec![finished])), vec![]);
        assert_eq!(board.terminals("s1").count(), 0, "an ended terminal is no member of its session");
        let restarted = board.apply(&event("t1", EventKind::Restarted(terminal("t1", Some("s1"), None))));
        assert_eq!(summary(&restarted), vec![pair("s1", None)]);
    }

    #[test]
    fn a_board_with_several_keys_tracks_terminals_with_any_and_the_first_key_names_the_value() {
        let labeled =
            |address: &str, labels: &[(&str, &str)]| Terminal { address: address.into(), labels: labels.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(), ..Default::default() };
        let mut board = StatusBoard::with_keys(&["session", "space"]);
        let changes = board.apply(&Change::Snapshot(vec![
            labeled("t1", &[("session", "s1")]),
            labeled("t2", &[("space", "s2")]),
            labeled("t3", &[("session", "s1"), ("space", "s2")]),
            labeled("t4", &[("other", "x")]),
        ]));
        assert_eq!(summary(&changes), vec![pair("s1", None), pair("s2", None), pair("s1", None)]);
        assert_eq!(board.terminals("s1").count(), 2);
        assert_eq!(board.terminals("s2").count(), 1);
        let lost = board.apply(&event("t2", EventKind::Labels { labels: Labels::new(), record: None }));
        assert_eq!(summary(&lost), vec![pair("s2", None)]);
    }
}
