use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::time::Duration;

use ktrlr_proto::{ErrorKind, Event, Missed, RpcError, Snapshot, Topic, notification, write_line};
use serde_json::Value;

use crate::State;
use crate::tasks::task_error;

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
        self.subscribers.retain(|sub| {
            if !sub.topics.contains(&topic) {
                return true;
            }
            match sub.tx.try_send(line.clone()) {
                Ok(()) => true,
                Err(TrySendError::Full(_)) => {
                    sub.behind.store(true, Ordering::SeqCst);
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
pub fn snapshot(state: &State, topics: &[Topic]) -> Result<Snapshot, RpcError> {
    let mut snapshot = Snapshot { machine: sessions::LOCAL_MACHINE.to_owned(), ..Snapshot::default() };
    if topics.is_empty() || topics.contains(&Topic::Tasks) {
        let items = state.tasks.all().map_err(task_error)?;
        let items = items
            .into_iter()
            .map(serde_json::to_value)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| RpcError::new(ErrorKind::Internal, e.to_string()))?;
        snapshot.tasks = Some(items);
    }
    if topics.is_empty() || topics.contains(&Topic::Sessions) {
        snapshot.sessions = Some(crate::agent_sessions::snapshot(state)?);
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
    Ok(snapshot)
}

/// The subscriber writer loop, generic over its output so tests can pause it.
///
/// Writes `reply` first, then queued lines. When the subscriber is behind it
/// calls `resync`, which must take the state lock, clear `behind`, drain the
/// queue and return the current seq and snapshot, all under that one lock so
/// no event falls between the drain and the snapshot. `resync` is told about
/// the subscription, not the other way round, so the writer never holds a
/// lock of its own. Sends a heartbeat after `heartbeat` without traffic.
/// Returns when the hub drops the subscriber or a write fails.
pub(crate) fn write_events(
    out: &mut impl Write,
    reply: Value,
    sub: Subscription,
    resync: impl Fn(&Subscription) -> io::Result<(u64, Snapshot)>,
    heartbeat: Duration,
) -> io::Result<()> {
    write_line(out, &reply)?;
    let mut last_seq = sub.seq;
    loop {
        if sub.behind.load(Ordering::SeqCst) {
            let (seq, snapshot) = resync(&sub)?;
            let missed = Missed { seq, snapshot };
            write_line(out, &notification("missed", serde_json::to_value(missed).map_err(io::Error::other)?))?;
            last_seq = seq;
            continue;
        }
        match sub.rx.recv_timeout(heartbeat) {
            Ok(line) => {
                if let Some(seq) = line["params"]["seq"].as_u64() {
                    last_seq = seq;
                }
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
            Ok((5, Snapshot { machine: "local".into(), tasks: Some(vec![json!({"id": "t-1"})]), ..Snapshot::default() }))
        };
        write_events(&mut out, json!({"reply": true}), sub, resync, Duration::from_secs(5)).unwrap();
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
            write_events(&mut out, json!({}), sub, |_| unreachable!("not behind"), Duration::from_millis(20)).unwrap();
            out
        });
        stop_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let out = writer.join().unwrap();
        assert!(!behind.load(Ordering::SeqCst));
        let written = lines(&out);
        assert!(written.iter().any(|l| l["method"] == "heartbeat" && l["params"]["seq"] == 1));
    }
}
