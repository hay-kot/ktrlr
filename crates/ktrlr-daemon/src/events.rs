use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::time::Duration;

use ktrlr_proto::{ErrorKind, Event, Missed, RpcError, Snapshot, Topic, notification, write_line};
use serde_json::Value;

use crate::errors::store_error;
use crate::{Inner, State};

#[derive(Default)]
pub struct EventHub {
    seq: u64,
    subscribers: Vec<Subscriber>,
}

struct Subscriber {
    topics: Vec<Topic>,
    tx: SyncSender<Value>,
    behind: Arc<AtomicBool>,
}

pub struct Subscription {
    /// The hub's seq when this subscriber registered: events after it follow.
    pub seq: u64,
    pub rx: Receiver<Value>,
    pub behind: Arc<AtomicBool>,
}

impl EventHub {
    /// Numbers the event and queues its line for every subscriber of `topic`.
    /// A full queue marks the subscriber behind instead of blocking the writer
    /// that holds the state lock. A dropped receiver removes the subscriber.
    pub fn publish(&mut self, topic: Topic, kind: &str, data: Value) {
        self.seq += 1;
        let event = Event { seq: self.seq, machine: sessions::LOCAL_MACHINE.to_owned(), kind: kind.to_string(), data };
        let line = notification("event", serde_json::to_value(event).expect("an event is JSON"));
        self.send(&[topic], &line);
    }

    /// Queues a line another machine produced for every subscriber of one of `topics`. It carries that machine's seq and name, so this hub's own count does not move.
    pub fn relay(&mut self, topics: &[Topic], line: Value) {
        self.send(topics, &line);
    }

    fn send(&mut self, topics: &[Topic], line: &Value) {
        self.subscribers.retain(|sub| {
            if !topics.iter().any(|topic| sub.topics.contains(topic)) {
                return true;
            }
            match sub.tx.try_send(line.clone()) {
                Ok(()) => true,
                Err(TrySendError::Full(_)) => {
                    // Once per fall behind: the subscriber gets a `missed` snapshot in place of what it lost.
                    if !sub.behind.swap(true, Ordering::SeqCst) {
                        tracing::warn!(topics = ?sub.topics, "an event subscriber fell behind: its queued events are dropped for a snapshot");
                    }
                    true
                }
                Err(TrySendError::Disconnected(_)) => false,
            }
        });
    }

    /// Empty `topics` means every topic.
    pub fn subscribe(&mut self, topics: Vec<Topic>, queue_len: usize) -> Subscription {
        let topics = if topics.is_empty() { Topic::ALL.to_vec() } else { topics };
        let (tx, rx) = sync_channel(queue_len);
        let behind = Arc::new(AtomicBool::new(false));
        self.subscribers.push(Subscriber { topics, tx, behind: behind.clone() });
        Subscription { seq: self.seq, rx, behind }
    }

    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// Ends every subscription: their receivers disconnect.
    pub(crate) fn close(&mut self) {
        self.subscribers.clear();
    }

    #[cfg(test)]
    pub(crate) fn subscriber_count(&self) -> usize {
        self.subscribers.len()
    }
}

/// The current state of each topic. Empty `topics` means every topic.
pub(crate) fn snapshot(inner: &Inner, state: &State, topics: &[Topic]) -> Result<Snapshot, RpcError> {
    let mut snapshot = Snapshot { machine: sessions::LOCAL_MACHINE.to_owned(), ..Snapshot::default() };
    if topics.is_empty() || topics.contains(&Topic::Tasks) {
        let items = state.tasks.all().map_err(store_error)?;
        let items = items.into_iter().map(serde_json::to_value).collect::<Result<Vec<_>, _>>().map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))?;
        snapshot.tasks = Some(items);
    }
    if topics.is_empty() || topics.contains(&Topic::Sessions) {
        snapshot.sessions = Some(crate::agent_sessions::snapshot(state)?);
        snapshot.ship = Some(crate::ship::unread(state)?);
        snapshot.asks = Some(crate::asks::pending(state));
    }
    if snapshot.ship.is_some() || topics.contains(&Topic::Inbox) {
        snapshot.newest_notification = Some(state.sessions.newest_notification().map_err(store_error)?);
    }
    if topics.is_empty() || topics.contains(&Topic::Config) {
        snapshot.config = Some(serde_json::json!({ "file": crate::config::FILE, "error": state.config_error }));
    }
    if topics.is_empty() || topics.contains(&Topic::Runs) {
        snapshot.runs = Some(crate::run_service::snapshot(state)?);
    }
    if topics.is_empty() || topics.contains(&Topic::Machines) {
        snapshot.machines = Some(crate::machines::snapshot(state)?);
    }
    if topics.is_empty() || topics.contains(&Topic::Pins) {
        snapshot.pins = Some(crate::pins::snapshot(state)?);
    }
    if topics.is_empty() || topics.contains(&Topic::Workspaces) {
        snapshot.workspaces = Some(crate::agent_workspaces::snapshot(inner, state));
    }
    if topics.is_empty() || topics.contains(&Topic::Reviews) {
        snapshot.reviews = Some(crate::reviews::snapshot(state)?);
    }
    if topics.is_empty() || topics.contains(&Topic::Inbox) {
        snapshot.inbox = Some(crate::inbox::snapshot(state));
        snapshot.inbox_notify = Some(crate::inbox::unread_notifies(state)?);
    }
    if topics.is_empty() || topics.contains(&Topic::Tags) {
        snapshot.tags = Some(crate::item_tags::snapshot(state)?);
    }
    // Every memory is a large snapshot that only a hub's cache needs, so a subscriber to every topic does not get it.
    // A memory store that can't be read (a memories.db from an older build) fails alone: `memory.*` ops say so, and
    // every other topic still flows. Leaving the rows out keeps a hub's last cache instead of emptying it.
    if topics.contains(&Topic::Memories) {
        match crate::memories::snapshot(state) {
            Ok(rows) => snapshot.memories = Some(rows),
            Err(error) => tracing::warn!(error = %error.message, "memories left out of the events snapshot"),
        }
    }
    crate::machines::qualify::own_snapshot(&mut snapshot);
    Ok(snapshot)
}

/// The seq a line carries when it counts this daemon's own events: remote machines' lines have their own counters.
fn own_seq(line: &Value) -> Option<u64> {
    let params = &line["params"];
    let machine = params["machine"].as_str().or_else(|| params["snapshot"]["machine"].as_str());
    if machine.is_some_and(|machine| machine != sessions::LOCAL_MACHINE) {
        return None;
    }
    params["seq"].as_u64()
}

/// The subscriber writer loop, generic over its output so tests can pause it.
///
/// Writes `reply` first, then `extra` (the snapshots of other machines, as
/// they stood when the subscription began), then queued lines. When the
/// subscriber is behind it calls `resync`, which must take the state lock,
/// clear `behind`, drain the queue and return the current seq and snapshot of
/// this machine and then of each other one, all under that one lock so no
/// event falls between the drain and the snapshots. `resync` is told about
/// the subscription, not the other way round, so the writer never holds a
/// lock of its own. Sends a heartbeat after `heartbeat` without traffic.
/// Returns when the hub drops the subscriber or a write fails.
pub(crate) fn write_events(
    out: &mut impl Write,
    reply: Value,
    extra: Vec<Value>,
    sub: Subscription,
    resync: impl Fn(&Subscription) -> io::Result<Vec<(u64, Snapshot)>>,
    heartbeat: Duration,
) -> io::Result<()> {
    write_line(out, &reply)?;
    for line in &extra {
        write_line(out, line)?;
    }
    let mut last_seq = sub.seq;
    loop {
        if sub.behind.load(Ordering::SeqCst) {
            for (seq, snapshot) in resync(&sub)? {
                if snapshot.machine == sessions::LOCAL_MACHINE {
                    last_seq = seq;
                }
                let missed = Missed { seq, snapshot };
                write_line(out, &notification("missed", serde_json::to_value(missed).map_err(io::Error::other)?))?;
            }
            continue;
        }
        match sub.rx.recv_timeout(heartbeat) {
            Ok(mut line) => {
                if let Some(seq) = own_seq(&line) {
                    last_seq = seq;
                }
                crate::machines::qualify::own_event(&mut line);
                crate::meter::sent("event", line["method"].as_str().unwrap_or_default(), &line);
                write_line(out, &line)?;
            }
            Err(RecvTimeoutError::Timeout) => write_line(out, &notification("heartbeat", serde_json::json!({"seq": last_seq})))?,
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn lines(out: &[u8]) -> Vec<Value> {
        String::from_utf8(out.to_vec()).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    #[test]
    fn a_full_queue_sets_behind_and_seq_keeps_counting() {
        let mut hub = EventHub::default();
        let sub = hub.subscribe(Vec::new(), 2);
        for n in 0..5 {
            hub.publish(Topic::Tasks, "task.created", json!({"n": n}));
        }
        assert!(sub.behind.load(Ordering::SeqCst));
        assert_eq!(hub.seq(), 5);
        let queued: Vec<u64> = sub.rx.try_iter().map(|l| l["params"]["seq"].as_u64().unwrap()).collect();
        assert_eq!(queued, [1, 2]);
    }

    #[test]
    fn every_event_names_its_machine() {
        let mut hub = EventHub::default();
        let sub = hub.subscribe(Vec::new(), 4);
        hub.publish(Topic::Sessions, "session.deleted", json!({"id": "s-1"}));
        let line = sub.rx.try_recv().unwrap();
        assert_eq!(line["params"]["machine"], "local");
    }

    #[test]
    fn a_relayed_line_keeps_the_other_machines_seq_and_does_not_move_this_ones() {
        let mut hub = EventHub::default();
        let sessions_only = hub.subscribe(vec![Topic::Sessions], 4);
        let tasks_only = hub.subscribe(vec![Topic::Tasks], 4);
        hub.relay(&[Topic::Sessions], json!({"method": "event", "params": {"seq": 40, "machine": "box"}}));
        assert_eq!(hub.seq(), 0);
        assert_eq!(sessions_only.rx.try_recv().unwrap()["params"]["seq"], 40);
        assert!(tasks_only.rx.try_recv().is_err());
    }

    #[test]
    fn only_this_machines_lines_move_the_heartbeat_seq() {
        assert_eq!(own_seq(&json!({"params": {"seq": 3, "machine": "local"}})), Some(3));
        assert_eq!(own_seq(&json!({"params": {"seq": 3, "snapshot": {"machine": "local"}}})), Some(3));
        assert_eq!(own_seq(&json!({"params": {"seq": 40, "machine": "box"}})), None);
        assert_eq!(own_seq(&json!({"params": {"seq": 40, "snapshot": {"machine": "box"}}})), None);
    }

    #[test]
    fn a_dropped_receiver_is_pruned_on_the_next_publish() {
        let mut hub = EventHub::default();
        let sub = hub.subscribe(Vec::new(), 2);
        let kept = hub.subscribe(Vec::new(), 2);
        assert_eq!(hub.subscriber_count(), 2);
        drop(sub);
        hub.publish(Topic::Tasks, "task.created", json!({}));
        assert_eq!(hub.subscriber_count(), 1);
        drop(kept);
    }

    #[test]
    fn a_subscription_reports_the_seq_it_started_at() {
        let mut hub = EventHub::default();
        hub.publish(Topic::Tasks, "task.created", json!({}));
        assert_eq!(hub.subscribe(Vec::new(), 2).seq, 1);
    }

    #[test]
    fn a_subscriber_that_is_behind_gets_the_reply_then_one_missed_and_no_queued_lines() {
        let mut hub = EventHub::default();
        let sub = hub.subscribe(Vec::new(), 2);
        for n in 0..5 {
            hub.publish(Topic::Tasks, "task.created", json!({"n": n}));
        }
        drop(hub);
        let mut out = Vec::new();
        let resync = |sub: &Subscription| {
            sub.behind.store(false, Ordering::SeqCst);
            while sub.rx.try_recv().is_ok() {}
            Ok(vec![(5, Snapshot { machine: "local".into(), tasks: Some(vec![json!({"id": "t-1"})]), ..Snapshot::default() })])
        };
        write_events(&mut out, json!({"reply": true}), Vec::new(), sub, resync, Duration::from_secs(5)).unwrap();
        let written = lines(&out);
        assert_eq!(written.len(), 2);
        assert_eq!(written[0], json!({"reply": true}));
        assert_eq!(written[1]["method"], "missed");
        assert_eq!(written[1]["params"], json!({"seq": 5, "snapshot": {"machine": "local", "tasks": [{"id": "t-1"}]}}));
    }

    #[test]
    fn an_idle_subscriber_gets_heartbeats_with_the_last_seq() {
        let mut hub = EventHub::default();
        hub.publish(Topic::Tasks, "task.created", json!({}));
        let sub = hub.subscribe(Vec::new(), 2);
        let behind = sub.behind.clone();
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
        let writer = std::thread::spawn(move || {
            let mut out = Vec::new();
            // A real hub outlives the writer; closing it here ends the loop after the heartbeat.
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(80));
                hub.close();
                let _ = stop_tx.send(());
            });
            write_events(&mut out, json!({}), Vec::new(), sub, |_| unreachable!("not behind"), Duration::from_millis(20)).unwrap();
            out
        });
        stop_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let out = writer.join().unwrap();
        assert!(!behind.load(Ordering::SeqCst));
        let written = lines(&out);
        assert!(written.iter().any(|l| l["method"] == "heartbeat" && l["params"]["seq"] == 1));
    }
}
