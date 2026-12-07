//! The core's event stream as the app's view of the terminals: the live set,
//! the `ktrlr.seen` marks and the inferred agent times.

use core_client::lines::{LineBuffer, Notice, notice};
use serde_json::{Value, json};
use std::collections::HashMap;

// Keep inferred times separate from the core's raw status_ms exposed by terminals().
pub const AGENT_SINCE: &str = "agent_since";

pub fn status_word(report: &Value) -> &Value {
    report.get("state").unwrap_or(if report.is_string() {
        report
    } else {
        &Value::Null
    })
}

pub fn agent_since(record: &Value) -> Option<u64> {
    record[AGENT_SINCE]
        .as_u64()
        .or_else(|| record["status_ms"].as_u64())
        .filter(|&ms| ms > 0)
}

/// Event streams are lines; DATA frame boundaries can fall anywhere in a line.
#[derive(Default)]
pub struct EventLines {
    lines: LineBuffer,
    /// The last event applied: older ones were in the snapshot.
    seq: u64,
    /// Every terminal the stream describes, in its order (schema/README.md, Events).
    terminals: Vec<Value>,
    /// Each terminal's highest `ktrlr.seen` among the label changes since the
    /// last `take_seen`: `terminals` keeps only the last, which may hide a
    /// write of ours under a later, lower one (docs/labels.md).
    seen: HashMap<String, u64>,
    /// A fresh snapshot replaced the terminals since the last `take_seen`.
    resynced: bool,
}

/// What a push changed.
#[derive(Default)]
pub struct Pushed {
    /// A layout document changed, or events were missed: read them again.
    pub docs: bool,
    pub terminals: bool,
}

impl EventLines {
    /// From `events.subscribe`'s reply: its `seq` and `terminals`.
    pub fn new(snapshot: &Value) -> Self {
        let terminals = snapshot["terminals"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        EventLines {
            seq: snapshot["seq"].as_u64().unwrap_or(0),
            terminals,
            resynced: true,
            ..Default::default()
        }
    }

    /// The `ktrlr.seen` values that went by, and whether a snapshot replaced everything.
    pub fn take_seen(&mut self) -> (HashMap<String, u64>, bool) {
        (
            std::mem::take(&mut self.seen),
            std::mem::take(&mut self.resynced),
        )
    }

    fn note_seen(&mut self, address: &Value, labels: &Value) {
        let (Some(address), Some(seen)) = (
            address.as_str(),
            labels["ktrlr.seen"]
                .as_str()
                .and_then(|s| s.parse::<u64>().ok()),
        ) else {
            return;
        };
        let high = self.seen.entry(address.to_owned()).or_default();
        *high = (*high).max(seen);
    }

    /// The live terminals, as `terminal.list` puts them.
    pub fn live(&self) -> Value {
        let live: Vec<&Value> = self
            .terminals
            .iter()
            .filter(|t| t["state"] == "live")
            .collect();
        json!({ "terminals": live })
    }

    /// Parent references from cores may still use host names. All app
    /// consumers need the same addresses as the terminal records themselves.
    pub fn live_for(&self, hello: &Value, machines: &Value) -> Value {
        let mut live = self.live();
        for terminal in live["terminals"].as_array_mut().into_iter().flatten() {
            let Some(parent) = terminal["parent"].as_str() else {
                continue;
            };
            let Some((prefix, id)) = parent.split_once('/') else {
                continue;
            };
            let local = [hello["core"]["id"].as_str(), hello["core"]["name"].as_str()]
                .contains(&Some(prefix));
            if local {
                terminal["parent"] = id.into();
                continue;
            }
            let known = machines["machines"].as_array().into_iter().flatten();
            // Preserve normalized names before considering a core's host name.
            let machine = known
                .clone()
                .find(|m| m["name"] == prefix || m["id"] == prefix)
                .or_else(|| {
                    let mut hosts = known.filter(|m| m["host"] == prefix);
                    match (hosts.next(), hosts.next()) {
                        (Some(machine), None) => Some(machine),
                        _ => None,
                    }
                });
            let Some(name) = machine.and_then(|m| m["name"].as_str()) else {
                continue;
            };
            terminal["parent"] = format!("{name}/{id}").into();
        }
        live
    }

    pub fn push(&mut self, bytes: &[u8]) -> Pushed {
        let mut pushed = Pushed::default();
        for line in self.lines.push(bytes) {
            match notice(&line) {
                Some(Notice::Missed { seq, terminals }) => {
                    self.terminals = terminals.as_array().cloned().unwrap_or_default();
                    self.seq = seq.unwrap_or(self.seq);
                    self.resynced = true;
                    pushed.docs = true;
                    pushed.terminals = true;
                }
                Some(Notice::Event {
                    seq,
                    kind,
                    terminal,
                    data,
                }) if seq.is_none_or(|s| s > self.seq) => {
                    self.seq = seq.unwrap_or(self.seq);
                    if kind == "doc" {
                        pushed.docs = true;
                    } else {
                        pushed.terminals |= self.apply(kind, terminal, data);
                    }
                }
                _ => {}
            }
        }
        pushed
    }

    /// One event's change to the terminal it names (schema/README.md, Events).
    fn apply(&mut self, kind: &str, address: &Value, data: &Value) -> bool {
        if matches!(kind, "created" | "restarted" | "labels") {
            self.note_seen(address, &data["labels"]);
        }
        let at = self.terminals.iter().position(|t| &t["address"] == address);
        let whole = match kind {
            "created" | "restarted" => Some(data),
            "labels" => data.get("record"),
            _ => None,
        };
        if let Some(record) = whole {
            match at {
                Some(i) => {
                    let prev = &self.terminals[i];
                    let mut record = record.clone();
                    if kind == "labels"
                        && status_word(&prev["status"]) == status_word(&record["status"])
                        && let Some(since) = agent_since(prev)
                    {
                        record[AGENT_SINCE] = since.into();
                    }
                    self.terminals[i] = record;
                }
                None => self.terminals.push(record.clone()),
            }
            return true;
        }
        let Some(i) = at else { return false };
        if kind == "removed" {
            self.terminals.remove(i);
            return true;
        }
        let t = &mut self.terminals[i];
        let mut set = |keys: &[&str]| keys.iter().for_each(|k| t[*k] = data[*k].clone());
        match kind {
            "finished" | "lost" => {
                set(&["reason", "exit_code", "signal", "finished_ms"]);
                t["state"] = if kind == "lost" { "live" } else { "finished" }.into();
                if kind == "lost" {
                    t["pid"] = Value::Null;
                }
                t.as_object_mut().map(|r| r.remove("foreground"));
            }
            "status" => {
                let changed = status_word(&t["status"]) != status_word(&data["status"]);
                if let Some(ms) = data["status_ms"].as_u64().filter(|&ms| ms > 0) {
                    t[AGENT_SINCE] = ms.into();
                } else if changed {
                    t[AGENT_SINCE] = crate::model::now_ms().into();
                }
                for key in ["status", "records", "reported"] {
                    t[key] = data[key].clone();
                }
            }
            "turn" => set(&["turn"]),
            "title" => set(&["title"]),
            "labels" => set(&["labels"]),
            "keep" => set(&["keep"]),
            "size" => set(&["cols", "rows"]),
            "foreground" => t["foreground"] = data.clone(),
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(lines: &mut EventLines, p: Value) -> bool {
        lines.apply(p["type"].as_str().unwrap(), &p["terminal"], &p["data"])
    }

    #[test]
    fn the_event_stream_keeps_the_terminals_as_the_core_has_them() {
        let event = |seq: u64, kind: &str, t: &str, data: Value| {
            format!(
                "{}\n",
                json!({"method": "event", "params": {"seq": seq, "type": kind, "terminal": t, "data": data}})
            )
        };
        let rec = |a: &str| json!({"address": a, "state": "live", "title": "", "labels": {}, "status": null});
        let mut lines = EventLines::new(&json!({"seq": 5, "terminals": [rec("t1")]}));
        let addresses = |l: &EventLines| {
            l.live()["terminals"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["address"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(addresses(&lines), ["t1"]);
        assert!(
            !lines
                .push(event(5, "title", "t1", json!({"title": "old"})).as_bytes())
                .terminals,
            "not newer than the snapshot"
        );
        let got = lines.push(
            format!(
                "{}{}",
                event(6, "created", "t2", rec("t2")),
                event(7, "title", "t1", json!({"title": "hi"}))
            )
            .as_bytes(),
        );
        assert!(got.terminals && !got.docs);
        assert_eq!(addresses(&lines), ["t1", "t2"]);
        assert_eq!(lines.live()["terminals"][0]["title"], "hi");
        lines.push(
            event(
                8,
                "status",
                "t2",
                json!({"status": {"state": "working"}, "records": {}, "reported": true}),
            )
            .as_bytes(),
        );
        lines.push(
            event(
                9,
                "foreground",
                "t2",
                json!({"pid": 7, "name": "vim", "argv": ["vim"], "cwd": "/src"}),
            )
            .as_bytes(),
        );
        assert_eq!(lines.live()["terminals"][1]["status"]["state"], "working");
        assert_eq!(lines.live()["terminals"][1]["foreground"]["cwd"], "/src");
        lines.push(
            event(
                10,
                "finished",
                "t1",
                json!({"reason": "exited", "exit_code": 0, "signal": null, "finished_ms": 1}),
            )
            .as_bytes(),
        );
        assert_eq!(addresses(&lines), ["t2"], "finished: no longer live");
        lines.push(event(11, "removed", "t2", json!({})).as_bytes());
        assert!(addresses(&lines).is_empty());
        let missed = format!(
            "{}\n",
            json!({"method": "missed", "params": {"seq": 20, "terminals": [rec("t9")]}})
        );
        let got = lines.push(missed.as_bytes());
        assert!(got.terminals && got.docs, "missed: everything again");
        assert_eq!(addresses(&lines), ["t9"]);
        assert!(
            lines
                .push(
                    format!(
                        "{}\n",
                        json!({"method": "event", "params": {"seq": 21, "type": "doc"}})
                    )
                    .as_bytes()
                )
                .docs
        );
    }

    #[test]
    fn agent_times_follow_state_words_and_support_older_cores() {
        let mut lines = EventLines::new(&json!({"terminals": [
            {"address": "t1", "state": "live", "status": {"state": "working"}, "status_ms": 123},
            {"address": "remote/t1", "state": "live", "status": {"state": "working"}}
        ]}));
        assert_eq!(agent_since(&lines.terminals[0]), Some(123));
        assert_eq!(agent_since(&lines.terminals[1]), None);

        let status = |lines: &mut EventLines, address: &str, data: Value| {
            assert!(apply(
                lines,
                json!({"terminal": address, "type": "status", "data": data})
            ));
        };
        status(
            &mut lines,
            "t1",
            json!({"status": {"state": "working", "app": "pi"}}),
        );
        assert_eq!(agent_since(&lines.terminals[0]), Some(123));
        status(
            &mut lines,
            "t1",
            json!({"status": {"state": "idle"}, "status_ms": 456}),
        );
        assert_eq!(agent_since(&lines.terminals[0]), Some(456));
        status(
            &mut lines,
            "remote/t1",
            json!({"status": {"state": "blocked"}}),
        );
        let observed = agent_since(&lines.terminals[1]).unwrap();
        assert!(observed > 0);
        assert!(apply(
            &mut lines,
            json!({"terminal": "remote/t1", "type": "labels", "data": {
                "record": {"address": "remote/t1", "state": "live", "status": {"state": "blocked"}, "labels": {"ktrlr.seen": "1"}}
            }})
        ));
        assert_eq!(agent_since(&lines.terminals[1]), Some(observed));
        assert!(apply(
            &mut lines,
            json!({"terminal": "t1", "type": "labels", "data": {
                "record": {"address": "t1", "state": "live", "status": {"state": "idle"}, "status_ms": 455, "labels": {"ktrlr.seen": "1"}}
            }})
        ));
        assert_eq!(agent_since(&lines.terminals[0]), Some(456));
    }

    #[test]
    fn a_seen_write_stays_known_under_a_later_lower_one() {
        let labels = |seq: u64, seen: &str| {
            format!(
                "{}\n",
                json!({"method": "event", "params": {"seq": seq, "type": "labels", "terminal": "t1", "data": {"labels": {"ktrlr.seen": seen}}}})
            )
        };
        let mut lines = EventLines::new(
            &json!({"seq": 1, "terminals": [{"address": "t1", "state": "live", "labels": {}}]}),
        );
        assert_eq!(
            lines.take_seen(),
            (HashMap::new(), true),
            "a snapshot: can't tell"
        );
        // Ours (5), then another client's mark unread (4), in one drain.
        lines.push(format!("{}{}", labels(2, "5"), labels(3, "4")).as_bytes());
        assert_eq!(lines.live()["terminals"][0]["labels"]["ktrlr.seen"], "4");
        assert_eq!(
            lines.take_seen(),
            (HashMap::from([("t1".to_owned(), 5)]), false)
        );
        assert_eq!(lines.take_seen(), (HashMap::new(), false));
        lines.push(
            format!(
                "{}\n",
                json!({"method": "missed", "params": {"seq": 9, "terminals": []}})
            )
            .as_bytes(),
        );
        assert!(lines.take_seen().1, "missed: can't tell");
    }

    #[test]
    fn parent_addresses_match_the_viewing_cores_terminal_addresses() {
        let lines = EventLines::new(&json!({"terminals": [
            {"address": "beta/t2", "state": "live", "parent": "host-local/t1"},
            {"address": "beta/t3", "state": "live", "parent": "host-alpha/t4"},
            {"address": "beta/t6", "state": "live", "parent": "t7"},
            {"address": "t10", "state": "live", "parent": "alpha-id/t4"},
            {"address": "t11", "state": "live", "parent": "local-id/t1"},
            {"address": "t12", "state": "live", "parent": "alpha/t4"},
            {"address": "t13", "state": "live", "parent": "unknown/t1"},
            {"address": "t14", "state": "live", "parent": null},
            {"address": "t15", "state": "live", "parent": "shared-host/t4"},
            {"address": "t16", "state": "live", "parent": "beta/t4"}
        ]}));
        let hello = json!({"core": {"id": "local-id", "name": "host-local"}});
        let machines = json!({"machines": [
            {"name": "alpha", "id": "alpha-id", "host": "host-alpha"},
            {"name": "beta", "id": "beta-id", "host": "host-beta"},
            {"name": "gamma", "id": "gamma-id", "host": "shared-host"},
            {"name": "delta", "id": "delta-id", "host": "shared-host"},
            {"name": "epsilon", "id": "epsilon-id", "host": "beta"}
        ]});
        let parents = |machines: &Value| {
            lines.live_for(&hello, machines)["terminals"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t["parent"].clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            parents(&machines),
            vec![
                json!("t1"),
                json!("alpha/t4"),
                json!("t7"),
                json!("alpha/t4"),
                json!("t1"),
                json!("alpha/t4"),
                json!("unknown/t1"),
                Value::Null,
                json!("shared-host/t4"),
                json!("beta/t4"),
            ]
        );
    }

    #[test]
    fn document_and_missed_events_reach_the_app_at_any_frame_boundary() {
        for line in [
            b"{\"method\":\"event\",\"params\":{\"type\":\"doc\"}}\n".as_slice(),
            b"{\"method\":\"missed\",\"params\":{\"terminals\":[]}}\n".as_slice(),
        ] {
            for at in 1..line.len() {
                let mut lines = EventLines::default();
                assert!(!lines.push(&line[..at]).docs);
                assert!(lines.push(&line[at..]).docs);
            }
            let mut lines = EventLines::default();
            let mut refresh = false;
            for chunk in line.chunks(3) {
                refresh |= lines.push(chunk).docs;
            }
            assert!(refresh);
        }
        let mut replacement = EventLines::default();
        assert!(replacement.push(b"{\"method\":\"missed\"}\n").docs);
    }
}
