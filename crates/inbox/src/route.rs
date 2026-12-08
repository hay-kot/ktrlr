//! Runs a workflow's graph: the messages a source returned go through script nodes, port by port, to deliver nodes.
//!
//! A message is a JSON object: a source's observation payload, which carries the item's `id`. Nodes run in topological order, and
//! each takes its messages in the order they arrived. A wire clones the message into its target, so branches never share one, and
//! a port with no wire drops what it gets.

use std::collections::BTreeMap;
use std::str::FromStr;

use flows::{Kv, KvWrite, ScriptRuntime, ScriptSpec};
use serde_json::Value;

use crate::Observation;
use crate::workflow::{NodeKind, Workflow};

/// The most sample messages a port report carries.
pub const SAMPLES: usize = 20;
const MAX_LOG_LINES: usize = 200;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct PortReport {
    pub count: usize,
    pub sample: Vec<Value>,
}

/// What one node did in one run.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct NodeReport {
    pub received: usize,
    /// One entry per output port. A source has one, a deliver or notify node none.
    pub emitted: Vec<PortReport>,
    /// Messages in that produced no message out: dropped by the script, or lost to its error.
    pub dropped: usize,
    pub logs: Vec<String>,
    /// The last error of a call. The message that caused it was dropped, and the rest still ran.
    pub error: Option<String>,
}

#[derive(Debug, Default)]
pub struct Run {
    pub reports: BTreeMap<String, NodeReport>,
    /// The messages each deliver node received, by node id.
    pub landed: BTreeMap<String, Vec<Value>>,
    /// The messages each notify node received, by node id.
    pub notified: BTreeMap<String, Vec<Value>>,
    /// The messages each start node (chat, session) received, by node id.
    pub started: BTreeMap<String, Vec<Value>>,
}

/// Compiles every script node of `workflow` into one runtime. The error names the node and the problem.
pub fn compile(workflow: &Workflow) -> Result<ScriptRuntime, String> {
    let specs = workflow
        .scripts()
        .map(|(node, script)| ScriptSpec {
            node: node.id.clone(),
            code: script.code.clone(),
            outputs: script.outputs,
            timeout: script.timeout,
        })
        .collect();
    ScriptRuntime::new(&workflow.id, specs)
}

/// Offers `sources` (the messages each source node returned, by node id) to the graph. `commit` receives the `kv` writes of each
/// call that succeeded, before the next call runs, so a script sees what it wrote for an earlier message.
pub fn run(
    workflow: &Workflow,
    scripts: &ScriptRuntime,
    sources: &BTreeMap<String, Vec<Value>>,
    kv: &Kv,
    commit: &mut dyn FnMut(&[KvWrite]),
) -> Run {
    let mut run = Run::default();
    let mut inputs: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for node in workflow.topological_order() {
        let (messages, outputs) = match &node.kind {
            NodeKind::Source(_) => (sources.get(&node.id).cloned().unwrap_or_default(), 1),
            NodeKind::Script(script) => {
                (inputs.remove(&node.id).unwrap_or_default(), script.outputs)
            }
            NodeKind::Deliver(_) | NodeKind::Notify(_) | NodeKind::Start(_) => (inputs.remove(&node.id).unwrap_or_default(), 0),
        };
        let mut report = NodeReport { received: messages.len(), emitted: vec![PortReport::default(); outputs], ..NodeReport::default() };
        let mut ports: Vec<Vec<Value>> = vec![Vec::new(); outputs];
        match &node.kind {
            NodeKind::Source(_) => ports[0] = messages,
            NodeKind::Script(_) => {
                for message in &messages {
                    let call = scripts.call(&node.id, message, kv);
                    let room = MAX_LOG_LINES.saturating_sub(report.logs.len());
                    report.logs.extend(call.logs.into_iter().take(room));
                    match call.error {
                        Some(error) => {
                            report.error = Some(error);
                            report.dropped += 1;
                        }
                        None => {
                            commit(&call.writes);
                            if call.ports.iter().all(Vec::is_empty) {
                                report.dropped += 1;
                            }
                            for (port, emitted) in call.ports.into_iter().enumerate() {
                                ports[port].extend(emitted);
                            }
                        }
                    }
                }
            }
            NodeKind::Deliver(_) => {
                report.emitted.clear();
                run.landed.insert(node.id.clone(), messages);
            }
            NodeKind::Notify(_) => {
                report.emitted.clear();
                run.notified.insert(node.id.clone(), messages);
            }
            NodeKind::Start(_) => {
                report.emitted.clear();
                run.started.insert(node.id.clone(), messages);
            }
        }
        for (port, messages) in ports.iter().enumerate() {
            report.emitted[port] = PortReport {
                count: messages.len(),
                sample: messages.iter().take(SAMPLES).cloned().collect(),
            };
            for wire in workflow
                .wires
                .iter()
                .filter(|wire| wire.from == node.id && wire.out == port)
            {
                inputs
                    .entry(wire.to.clone())
                    .or_default()
                    .extend(messages.iter().cloned());
            }
        }
        run.reports.insert(node.id.clone(), report);
    }
    run
}

/// The item a message that reached an inbox stands for. `id` is the item's key within `key_scope`; the other fields are what a
/// source's observation draws from its payload, so a message a script left alone makes the observation the source made.
pub fn observation(message: &Value, key_kind: &str, key_scope: &str) -> Result<Observation, String> {
    let id = match message.get("id") {
        Some(Value::String(id)) if !id.is_empty() => id.clone(),
        _ => return Err("a message that reaches an inbox needs an id (a non-empty string)".into()),
    };
    let text = |field: &str| message.get(field).and_then(Value::as_str).unwrap_or_default().to_owned();
    let state = match text("state") {
        state if state.is_empty() => "open".to_owned(),
        state => state.to_lowercase(),
    };
    let updated_at = jiff::Timestamp::from_str(&text("updatedAt")).map_or(0, |at| at.as_millisecond());
    Ok(Observation { key_kind: key_kind.to_owned(), key_scope: key_scope.to_owned(), key_id: id, title: text("title"), url: text("url"), kind: text("kind"), state, updated_at, payload: message.clone() })
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use flows::KvBackend;
    use serde_json::json;

    use super::*;
    use crate::workflow::parse;

    struct NoKv;
    impl KvBackend for NoKv {
        fn get(&mut self, _: &str, _: &str) -> Option<String> {
            None
        }
        fn keys(&mut self, _: &str, _: &str) -> Vec<String> {
            Vec::new()
        }
    }

    fn go(workflow_text: &str, sources: Value) -> Run {
        let workflow = parse("w", workflow_text).unwrap();
        let scripts = compile(&workflow).unwrap();
        let kv: Kv = Rc::new(RefCell::new(NoKv));
        let sources = serde_json::from_value(sources).unwrap();
        run(&workflow, &scripts, &sources, &kv, &mut |_| {})
    }

    const SPLIT: &str = "nodes:
  - {id: src, type: github, query: x}
  - id: by-repo
    type: script
    outputs: 2
    code: |
      return msg.repo === 'acme/app' ? [msg, null] : [null, msg];
  - {id: app, type: deliver, inbox: in-app}
  - {id: rest, type: deliver, inbox: in-rest}
wires:
  - {from: src, to: by-repo}
  - {from: by-repo, out: 0, to: app}
  - {from: by-repo, out: 1, to: rest}
";

    #[test]
    fn a_script_splits_a_snapshot_between_inboxes_by_port() {
        let result = go(SPLIT, json!({"src": [{"id": "acme/app#1", "repo": "acme/app"}, {"id": "acme/lib#2", "repo": "acme/lib"}, {"id": "acme/app#3", "repo": "acme/app"}]}));
        assert_eq!(result.landed["app"].iter().map(|m| m["id"].as_str().unwrap()).collect::<Vec<_>>(), ["acme/app#1", "acme/app#3"]);
        assert_eq!(result.landed["rest"].len(), 1);
        let split = &result.reports["by-repo"];
        assert_eq!((split.received, split.dropped, split.emitted[0].count, split.emitted[1].count), (3, 0, 2, 1));
        assert_eq!(result.reports["src"].emitted[0].count, 3);
        assert_eq!(result.reports["app"].received, 2);
    }

    #[test]
    fn fan_out_clones_an_unwired_port_drops_and_an_error_drops_only_its_message() {
        let text = "nodes:
  - {id: src, type: github, query: x}
  - id: mark
    type: script
    outputs: 2
    code: |
      if (msg.boom) throw new Error('boom ' + msg.id);
      msg.seen = true;
      console.log('saw', msg.id);
      return [msg, msg];
  - {id: a, type: deliver, inbox: in-a}
  - {id: b, type: deliver, inbox: in-b}
wires:
  - {from: src, to: mark}
  - {from: mark, out: 0, to: a}
  - {from: mark, out: 0, to: b}
";
        let result = go(text, json!({"src": [{"id": "1"}, {"id": "2", "boom": true}, {"id": "3"}]}));
        assert_eq!(result.landed["a"], result.landed["b"]);
        assert_eq!(result.landed["a"].len(), 2);
        assert_eq!(result.landed["a"][0]["seen"], json!(true));
        let report = &result.reports["mark"];
        assert_eq!((report.received, report.dropped, report.emitted[0].count, report.emitted[1].count), (3, 1, 2, 2));
        assert!(report.error.as_deref().unwrap().contains("boom 2"));
        assert_eq!(report.logs, ["saw 1", "saw 3"]);
    }

    #[test]
    fn two_sources_into_one_script_and_a_chain_of_scripts_run_in_order() {
        let text = "nodes:
  - {id: s1, type: github, query: x}
  - {id: s2, type: github, query: y}
  - {id: tag, type: script, code: 'msg.path = (msg.path || \"\") + \"t\"; return msg;'}
  - {id: tag2, type: script, code: 'msg.path += \"u\"; return msg;'}
  - {id: in, type: deliver, inbox: in-in}
wires:
  - {from: s1, to: tag}
  - {from: s2, to: tag}
  - {from: tag, to: tag2}
  - {from: tag2, to: in}
";
        let result = go(text, json!({"s1": [{"id": "a"}], "s2": [{"id": "b"}]}));
        assert_eq!(result.landed["in"], [json!({"id": "a", "path": "tu"}), json!({"id": "b", "path": "tu"})]);
    }

    #[test]
    fn a_message_is_an_item_when_it_has_an_id_and_otherwise_an_error() {
        let message = json!({"id": "acme/app#7", "title": "T", "url": "u", "kind": "pr", "state": "MERGED", "updatedAt": "2026-12-05T10:00:00Z"});
        let observation = observation(&message, "github", "github.com").unwrap();
        assert_eq!((observation.key_id.as_str(), observation.title.as_str(), observation.state.as_str()), ("acme/app#7", "T", "merged"));
        assert_eq!(observation.updated_at, crate::github::millis("2026-12-05T10:00:00Z"));
        assert!(observation.updated_at > 0);
        assert_eq!(observation.payload, message);
        assert!(super::observation(&json!({"title": "x"}), "github", "h").is_err());
        assert!(super::observation(&json!({"id": 5}), "github", "h").is_err());
    }

    #[test]
    fn a_notify_node_gets_a_copy_of_what_a_deliver_node_gets() {
        let text = "nodes:
  - {id: src, type: github, query: x}
  - {id: d, type: deliver, inbox: in-d}
  - {id: n, type: notify}
wires:
  - {from: src, to: d}
  - {from: src, to: n}
";
        let result = go(text, json!({"src": [{"id": "1"}, {"id": "2"}]}));
        assert_eq!(result.landed["d"], result.notified["n"]);
        assert_eq!((result.reports["n"].received, result.reports["n"].emitted.len()), (2, 0));
    }
}
