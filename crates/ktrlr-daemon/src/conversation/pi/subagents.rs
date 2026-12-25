//! The subagents that a pi extension reports in the `details` of its tool call.
//!
//! pi has no subagents of its own: each extension starts them its own way and says what it likes about them. A mapper here
//! knows one shape: the contract that any extension can write, or what one known package sends. A call goes to a mapper by that
//! shape and never by the tool's name, because several packages call their tool `subagent`. A shape nobody knows stays a plain
//! tool call.

pub(in crate::conversation) mod background;
pub(in crate::conversation) mod transcript;

use super::THINKING_LEVELS;
use crate::conversation::clip_words;
use ktrlr_ops::agent::conversation::{Subagent, SubagentStatus, ToolCall, ToolStatus};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

const MAX_TITLE: usize = 120;
const MAX_LINE: usize = 200;
/// An extension decides what it lists, and every update is stored and sent to each view. One of pi-subagents' own calls
/// starts 64 children at most, with short ids.
const MAX_CHILDREN: usize = 256;
const MAX_ID: usize = 1024;
/// The title of a child until something names it.
const UNTITLED: &str = "Subagent";
/// What `site/docs/guides/pi-extensions.md` tells extension authors to write. A change that breaks their extensions takes a new
/// version, read beside this one.
const CONTRACT_VERSION: u64 = 1;

/// What one report says about one child. Whatever it leaves out keeps its last value.
#[derive(Default, Clone)]
struct Report {
    title: Option<String>,
    kind: Option<String>,
    status: Option<SubagentStatus>,
    last: Option<String>,
    error: Option<String>,
    tokens: Option<u64>,
    model: Option<String>,
}

/// Puts the children that `details` reports into `tool`. Details of any other shape leave it as it is.
pub(super) fn report(tool: &mut ToolCall, details: &Value) {
    let children = Children::of(&mut tool.subagents);
    if details["ktrlr"]["version"] == CONTRACT_VERSION {
        contract_children(&details["ktrlr"], children);
    } else if starts_foreground_children(details) {
        if details["mode"] == "workflow" {
            workflow_children(details, children);
        } else {
            indexed_children(details, children);
        }
    } else if is_pi_example(details) {
        example_children(details, children);
    }
}

/// The children a call has, found by id.
struct Children<'a> {
    rows: &'a mut Vec<Subagent>,
    at: HashMap<String, usize>,
}

impl Children<'_> {
    fn of(rows: &mut Vec<Subagent>) -> Children<'_> {
        let at = rows.iter().enumerate().map(|(at, child)| (child.id.clone(), at)).collect();
        Children { rows, at }
    }

    /// The child `id`, a new one when the call has room for it.
    fn child(&mut self, id: &str) -> Option<&mut Subagent> {
        if let Some(at) = self.at.get(id) {
            return self.rows.get_mut(*at);
        }
        if self.rows.len() >= MAX_CHILDREN || id.len() > MAX_ID {
            return None;
        }
        self.at.insert(id.to_owned(), self.rows.len());
        self.rows.push(Subagent { id: id.to_owned(), title: UNTITLED.to_owned(), ..Subagent::default() });
        self.rows.last_mut()
    }
}

/// Ends the children that are still open when `tool` ends, but those that `goes_on` names: nothing reports the others after it.
/// `aborted` says that a Stop ended it.
pub(super) fn end(tool: &mut ToolCall, aborted: bool, goes_on: impl Fn(&str) -> bool) {
    let (status, error) = match tool.status {
        _ if aborted => (SubagentStatus::Stopped, None),
        ToolStatus::Failed => (SubagentStatus::Failed, first_line(&tool.output)),
        _ => (SubagentStatus::Lost, None),
    };
    for child in tool.subagents.iter_mut().filter(|child| child.status.open() && !goes_on(&child.id)) {
        child.status = status;
        child.error.clone_from(&error);
    }
}

/// The children an extension reports in ktrlr's own shape. A row without a usable id or status is left out, and anything else
/// that is missing or of the wrong type counts as not said.
fn contract_children(contract: &Value, mut children: Children) {
    for row in rows(&contract["subagents"]) {
        let Some(id) = row["id"].as_str().filter(|id| !id.trim().is_empty()) else { continue };
        let Some(status) = row["status"].as_str().and_then(contract_status) else { continue };
        let Some(child) = children.child(id) else { continue };
        let line = |key: &str, max| text(&row[key]).map(|value| one_line(value, max));
        let report = Report {
            title: line("title", MAX_TITLE),
            kind: line("kind", MAX_TITLE),
            status: Some(status),
            last: line("last", MAX_LINE),
            error: text(&row["error"]).and_then(first_line),
            tokens: row["tokens"].as_u64().filter(|tokens| *tokens > 0),
            model: model_of(row),
        };
        merge(child, report);
    }
}

/// Only the words the author's page lists: any other word accepted here would be one to keep.
fn contract_status(word: &str) -> Option<SubagentStatus> {
    Some(match word {
        "queued" => SubagentStatus::Queued,
        "running" => SubagentStatus::Running,
        "done" => SubagentStatus::Done,
        "failed" => SubagentStatus::Failed,
        "stopped" => SubagentStatus::Stopped,
        _ => return None,
    })
}

/// The example extension of pi 1.8.0 (`examples/extensions/subagent`), which people copy and change. It has no id of its own to
/// know it by, so every result has to look like one of its results.
fn is_pi_example(details: &Value) -> bool {
    let is_result = |row: &Value| {
        row["agent"].is_string()
            && row["task"].is_string()
            && matches!(row["agentSource"].as_str(), Some("user" | "project" | "unknown"))
            && matches!(row["status"].as_str(), Some("pending" | "running" | "completed" | "failed" | "aborted"))
    };
    matches!(details["mode"].as_str(), Some("single" | "parallel" | "chain")) && details["isError"].is_boolean() && rows(&details["results"]).all(is_result)
}

/// The example gives its children no id. Their place in the list never changes: a chain only adds to its end.
fn example_children(details: &Value, mut children: Children) {
    for (at, result) in rows(&details["results"]).enumerate() {
        let Some(child) = children.child(&at.to_string()) else { continue };
        let report = Report {
            title: text(&result["task"]).and_then(|task| task.lines().next()).map(|line| one_line(line, MAX_TITLE)),
            kind: text(&result["agent"]).map(|agent| one_line(agent, MAX_TITLE)),
            status: result["status"].as_str().and_then(status_of),
            last: last_call(&result["messages"]),
            error: text(&result["errorMessage"]).or_else(|| text(&result["stderr"])).and_then(first_line),
            tokens: tokens_of(&Value::Null, result),
            model: model_of(result),
        };
        merge(child, report);
    }
}

/// The newest tool call in a child's messages. Every update carries all of them, so the search starts at the end.
fn last_call(messages: &Value) -> Option<String> {
    let mut parts = rows(messages).rev().flat_map(|message| rows(&message["content"]).rev());
    let call = parts.find(|part| part["type"] == "toolCall")?;
    let name = text(&call["name"])?;
    let about = ["command", "path", "file_path", "pattern"].into_iter().find_map(|key| text(&call["arguments"][key]));
    Some(one_line(&about.map_or_else(|| name.to_owned(), |about| format!("{name}: {about}")), MAX_LINE))
}

/// pi-subagents 0.90.0. pi's own example extension has the same modes and results but no run id, and a background launch
/// (`asyncId`) answers before its children did anything.
fn starts_foreground_children(details: &Value) -> bool {
    matches!(details["mode"].as_str(), Some("single" | "parallel" | "chain" | "workflow")) && details["runId"].is_string() && details["asyncId"].is_null()
}

/// The children of a call that lists them by index, in `progress` while they run and in `results`.
fn indexed_children(details: &Value, mut children: Children) {
    let mut by_index: BTreeMap<u64, [&Value; 2]> = BTreeMap::new();
    for (list, key) in ["progress", "results"].into_iter().enumerate() {
        for (at, row) in rows(&details[key]).enumerate() {
            let found = &mut by_index.entry(row["index"].as_u64().unwrap_or(at as u64)).or_insert([&Value::Null; 2])[list];
            if found.is_null() {
                *found = row;
            }
        }
    }
    for (at, [progress, result]) in by_index {
        let Some(child) = children.child(&at.to_string()) else { continue };
        // A running child's result says exit code 0 all along, so it counts only once the progress has ended or gone. A stop is
        // the exception: pi-subagents answers for the child before it moves the progress on.
        let status = match progress["status"].as_str().map(status_of) {
            _ if was_stopped(result) => Some(SubagentStatus::Stopped),
            Some(status) if result.is_null() || status.is_none_or(SubagentStatus::open) => status,
            _ if result.is_null() => None,
            _ => Some(result_status(result)),
        };
        let agent = text(&progress["agent"]).or_else(|| text(&result["agent"]));
        let report = Report {
            title: session_title(progress, agent).or_else(|| session_title(result, agent)),
            kind: agent.map(|agent| one_line(agent, MAX_TITLE)),
            status,
            last: last_step(progress),
            error: text(&result["error"]).or_else(|| text(&progress["error"])).and_then(first_line),
            tokens: tokens_of(progress, result),
            model: model_of(progress).or_else(|| model_of(result)),
        };
        merge(child, report);
    }
}

/// The children of a workflow, which is also what a parallel call runs as. `results` fills in only at the end.
fn workflow_children(details: &Value, mut children: Children) {
    let runs: HashMap<&str, &Value> = rows(&details["workflow"]["trace"]).filter(|step| step["operation"] == "run").filter_map(|step| Some((step["key"].as_str()?, step))).collect();
    let mut results: HashMap<&str, &Value> = HashMap::new();
    for result in rows(&details["results"]) {
        if let Some(key) = result["workflowKey"].as_str() {
            results.entry(key).or_insert(result);
        }
    }
    for row in rows(&details["workflowChildren"]["children"]) {
        let Some(id) = row["childId"].as_str() else { continue };
        let Some(child) = children.child(id) else { continue };
        let (run, result) = (runs.get(id).copied().unwrap_or(&Value::Null), results.get(id).copied().unwrap_or(&Value::Null));
        let agent = text(&row["agent"]).or_else(|| text(&result["agent"]));
        let report = Report {
            title: text(&run["label"]).map(|label| one_line(label, MAX_TITLE)).or_else(|| session_title(row, agent)),
            kind: agent.map(|agent| one_line(agent, MAX_TITLE)),
            status: row["state"].as_str().and_then(status_of),
            last: last_step(&row["activity"]),
            error: text(&result["error"]).or_else(|| text(&run["error"])).and_then(first_line),
            tokens: tokens_of(&row["activity"], result),
            model: model_of(row).or_else(|| model_of(result)),
        };
        merge(child, report);
    }
}

fn merge(child: &mut Subagent, report: Report) {
    let status = report.status.unwrap_or(child.status);
    // The end the daemon gave a child it lost, or one that went on, was not its own.
    if status.open() || child.status == SubagentStatus::Lost && status != SubagentStatus::Lost {
        child.ended_at = None;
    }
    child.status = status;
    child.error = report.error.or_else(|| child.error.take()).filter(|_| child.status == SubagentStatus::Failed);
    child.title = report.title.unwrap_or_else(|| std::mem::take(&mut child.title));
    child.kind = report.kind.or_else(|| child.kind.take());
    child.last = report.last.or_else(|| child.last.take());
    child.tokens = report.tokens.or(child.tokens);
    child.model = report.model.or_else(|| child.model.take());
}

/// None for a word this version of the mapper does not know.
fn status_of(word: &str) -> Option<SubagentStatus> {
    Some(match word {
        "pending" | "queued" => SubagentStatus::Queued,
        // A detached one goes on without its call, inside pi.
        "running" | "detached" => SubagentStatus::Running,
        "complete" | "completed" => SubagentStatus::Done,
        "failed" | "partial" | "rejected" => SubagentStatus::Failed,
        "paused" | "stopped" | "aborted" => SubagentStatus::Stopped,
        _ => return None,
    })
}

fn was_stopped(result: &Value) -> bool {
    result["stopped"] == true || result["interrupted"] == true
}

fn result_status(result: &Value) -> SubagentStatus {
    if was_stopped(result) {
        SubagentStatus::Stopped
    } else if result["detached"] == true {
        SubagentStatus::Running
    } else if result["timedOut"] == true || result["exitCode"].as_i64().is_some_and(|code| code != 0) {
        SubagentStatus::Failed
    } else {
        SubagentStatus::Done
    }
}

/// pi-subagents names a child's session "<agent>: <what it does>".
fn session_title(row: &Value, agent: Option<&str>) -> Option<String> {
    let name = text(&row["sessionName"])?;
    let title = agent.and_then(|agent| name.strip_prefix(agent)?.strip_prefix(": ")).unwrap_or(name);
    Some(one_line(title, MAX_TITLE))
}

fn last_step(row: &Value) -> Option<String> {
    let tool = text(&row["currentTool"])?;
    Some(one_line(&text(&row["currentToolArgs"]).map_or_else(|| tool.to_owned(), |args| format!("{tool}: {args}")), MAX_LINE))
}

/// The model as the conversation's own is written, without a thinking level behind it (`provider/id:high`).
fn model_of(row: &Value) -> Option<String> {
    let model = text(&row["model"])?;
    let model = model.rsplit_once(':').filter(|(_, level)| THINKING_LEVELS.contains(level)).map_or(model, |(model, _)| model);
    Some(one_line(model, MAX_TITLE))
}

/// What a child used: input and output, without what came from the cache. That is how pi-subagents counts, so every row does.
/// The children of its parallel calls report only their `usage`, and only at the end. pi's example reports nothing else.
fn tokens_of(progress: &Value, result: &Value) -> Option<u64> {
    let summed = || Some(result["usage"]["input"].as_u64()?.saturating_add(result["usage"]["output"].as_u64()?));
    let tokens = progress["tokens"].as_u64().or_else(|| result["progressSummary"]["tokens"].as_u64()).or_else(summed);
    tokens.filter(|tokens| *tokens > 0)
}

fn rows(list: &Value) -> impl DoubleEndedIterator<Item = &Value> {
    list.as_array().into_iter().flatten()
}

fn text(value: &Value) -> Option<&str> {
    value.as_str().map(str::trim).filter(|text| !text.is_empty())
}

fn first_line(text: &str) -> Option<String> {
    text.lines().map(str::trim).find(|line| !line.is_empty()).map(|line| clip_words(line, MAX_LINE))
}

fn one_line(text: &str, max: usize) -> String {
    clip_words(&text.split_whitespace().collect::<Vec<_>>().join(" "), max)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn after(details: &[Value]) -> ToolCall {
        let mut tool = ToolCall::default();
        details.iter().for_each(|d| report(&mut tool, d));
        tool
    }

    fn rows(tool: &ToolCall) -> Vec<(&str, &str, SubagentStatus)> {
        tool.subagents.iter().map(|s| (s.id.as_str(), s.title.as_str(), s.status)).collect()
    }

    /// The records of pi-subagents 0.90.0 for one child in the foreground, trimmed. A running child's result reads as
    /// exit code 0 all along, so only its progress says that it runs.
    fn single(progress: Value) -> Value {
        json!({"mode": "single", "runId": "46fcc2f2", "progress": [progress],
               "results": [{"index": 0, "agent": "worker", "exitCode": 0, "task": "[prompt redacted]", "sessionName": "worker: Find the limiter", "model": "fake/fake:high", "thinking": "high"}]})
    }

    fn running(tool: Value) -> Value {
        let mut progress = json!({"index": 0, "agent": "worker", "sessionName": "worker: Find the limiter", "status": "running", "task": "[prompt redacted]",
                                  "toolCount": 1, "tokens": 110, "model": "fake/fake:high", "thinking": "high", "durationMs": 1014});
        progress.as_object_mut().unwrap().extend(tool.as_object().unwrap().clone());
        single(progress)
    }

    #[test]
    fn a_single_foreground_child_is_one_row_from_its_first_update_to_its_result() {
        let mut tool = after(&[running(json!({"currentTool": "bash", "currentToolArgs": "sleep 2;\n echo child-ran"}))]);
        let child = Subagent {
            id: "0".into(),
            title: "Find the limiter".into(),
            kind: Some("worker".into()),
            status: SubagentStatus::Running,
            last: Some("bash: sleep 2; echo child-ran".into()),
            tokens: Some(110),
            model: Some("fake/fake".into()),
            ..Subagent::default()
        };
        assert_eq!(tool.subagents, [child.clone()], "the agent's name is its kind, and the thinking level is not part of the model");
        report(&mut tool, &running(json!({})));
        assert_eq!(tool.subagents[0].last, child.last, "between two tools the last one stays");
        tool.subagents[0].started_at = Some(5);
        report(
            &mut tool,
            &json!({"mode": "single", "runId": "46fcc2f2", "results": [{"index": 0, "agent": "worker", "exitCode": 0, "sessionName": "worker: Find the limiter",
                    "model": "fake/fake:high", "thinking": "high", "progressSummary": {"toolCount": 1, "tokens": 220, "durationMs": 2655}}]}),
        );
        assert_eq!(tool.subagents, [Subagent { status: SubagentStatus::Done, tokens: Some(220), started_at: Some(5), ..child }]);
    }

    #[test]
    fn a_child_that_used_no_tokens_yet_has_no_count() {
        assert_eq!(after(&[running(json!({"tokens": 0}))]).subagents[0].tokens, None);
    }

    #[test]
    fn a_child_that_ended_badly_says_how() {
        let ended = |extra: Value| {
            let mut result = json!({"index": 0, "agent": "worker", "exitCode": 1});
            result.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            let child = after(&[json!({"mode": "single", "runId": "r", "results": [result]})]).subagents.remove(0);
            (child.status, child.error)
        };
        assert_eq!(ended(json!({"error": "No API key\nfor fake"})), (SubagentStatus::Failed, Some("No API key".into())));
        assert_eq!(ended(json!({"exitCode": 0, "timedOut": true})), (SubagentStatus::Failed, None));
        assert_eq!(ended(json!({"stopped": true, "error": "stopped"})), (SubagentStatus::Stopped, None), "a stop is not a failure");
        assert_eq!(ended(json!({"interrupted": true})), (SubagentStatus::Stopped, None));
        assert_eq!(ended(json!({"detached": true, "exitCode": 0})), (SubagentStatus::Running, None), "it goes on without the call");
    }

    fn workflow(children: Value, results: Value, trace: Value) -> Value {
        json!({"mode": "workflow", "runId": "w1", "results": results, "workflow": {"trace": trace},
               "workflowChildren": {"version": 1, "parentToolCallId": "call_1", "workflowRunId": "w1", "inventoryComplete": false, "workflowState": "running", "children": children}})
    }

    #[test]
    fn children_in_parallel_are_a_row_each_with_their_own_end() {
        let trace = json!([{"operation": "run", "key": "a", "state": "started", "label": "Review the auth flow"}, {"operation": "host", "key": "b", "state": "started", "label": "a gate"}]);
        let live = workflow(
            json!([{"childId": "a", "state": "running", "agent": "reviewer", "sessionName": "reviewer: x", "activity": {"currentTool": "read", "tokens": 90}}, {"childId": "b", "state": "pending"}]),
            json!([]),
            trace.clone(),
        );
        let mut tool = after(&[live]);
        assert_eq!(rows(&tool), [("a", "Review the auth flow", SubagentStatus::Running), ("b", "Subagent", SubagentStatus::Queued)], "a gate is not an agent");
        assert_eq!((tool.subagents[0].last.as_deref(), tool.subagents[0].tokens), (Some("read"), Some(90)));
        report(
            &mut tool,
            &workflow(
                json!([{"childId": "a", "state": "completed", "runId": "r1", "agent": "reviewer"}, {"childId": "b", "state": "failed", "runId": "r2", "agent": "scout", "sessionName": "scout: Map it"}]),
                json!([{"index": 0, "workflowKey": "a", "exitCode": 0, "progressSummary": {"tokens": 400}}, {"index": 0, "workflowKey": "b", "exitCode": 1, "error": "rate limited", "usage": {"input": 2704, "output": 171, "cacheRead": 2660}}]),
                trace,
            ),
        );
        assert_eq!(rows(&tool), [("a", "Review the auth flow", SubagentStatus::Done), ("b", "Map it", SubagentStatus::Failed)]);
        assert_eq!((tool.subagents[0].tokens, tool.subagents[1].error.as_deref()), (Some(400), Some("rate limited")));
        assert_eq!(tool.subagents[1].tokens, Some(2875), "a real parallel call sends no summary, only the usage the summary adds up");
    }

    #[test]
    fn a_word_nobody_knows_keeps_the_last_status() {
        let state = |word: &str| workflow(json!([{"childId": "a", "state": word}]), json!([]), json!([]));
        assert_eq!(after(&[state("pending"), state("pondering")]).subagents[0].status, SubagentStatus::Queued);
        assert_eq!(after(&[state("rejected")]).subagents[0].status, SubagentStatus::Failed);
        assert_eq!(after(&[state("paused")]).subagents[0].status, SubagentStatus::Stopped);
    }

    fn contract(subagents: Value) -> Value {
        json!({"ktrlr": {"version": 1, "subagents": subagents}})
    }

    #[test]
    fn an_extension_that_writes_the_contract_has_a_row_for_each_child() {
        let mut tool = after(&[contract(json!([
            {"id": "a", "title": "Find the limiter", "kind": "scout", "status": "running", "last": "grep: rate_limit", "tokens": 1200, "model": "fake/small:high"},
            {"id": "b", "status": "queued"}
        ]))]);
        let first = Subagent {
            id: "a".into(),
            title: "Find the limiter".into(),
            kind: Some("scout".into()),
            status: SubagentStatus::Running,
            last: Some("grep: rate_limit".into()),
            tokens: Some(1200),
            model: Some("fake/small".into()),
            ..Subagent::default()
        };
        let second = Subagent { id: "b".into(), title: "Subagent".into(), status: SubagentStatus::Queued, ..Subagent::default() };
        assert_eq!(tool.subagents, [first.clone(), second.clone()], "only the id and the status are required");
        report(&mut tool, &contract(json!([{"id": "b", "status": "failed", "error": "No API key\nfor fake"}])));
        let failed = Subagent { status: SubagentStatus::Failed, error: Some("No API key".into()), ..second };
        assert_eq!(tool.subagents, [first.clone(), failed.clone()], "a child that a report leaves out stays as it was");
        report(&mut tool, &contract(json!([{"id": "a", "status": "done", "error": "not a failure"}])));
        assert_eq!(tool.subagents, [Subagent { status: SubagentStatus::Done, ..first }, failed], "and so does each field");
        assert_eq!(after(&[contract(json!([{"id": "a", "status": "stopped"}]))]).subagents[0].status, SubagentStatus::Stopped);
    }

    #[test]
    fn a_failed_child_keeps_its_reason_until_it_runs_again() {
        let mut tool = after(&[contract(json!([{"id": "a", "status": "failed", "error": "No API key"}])), contract(json!([{"id": "a", "status": "failed"}]))]);
        assert_eq!(tool.subagents[0].error.as_deref(), Some("No API key"));
        report(&mut tool, &contract(json!([{"id": "a", "status": "running"}])));
        report(&mut tool, &contract(json!([{"id": "a", "status": "failed"}])));
        assert_eq!(tool.subagents[0].error, None, "the reason was that of the first try");
    }

    #[test]
    fn a_contract_row_with_wrong_types_loses_only_what_is_wrong() {
        let odd = json!({"id": "a", "status": "running", "title": 7, "kind": ["scout"], "last": {}, "tokens": -4, "model": false, "error": 1});
        let bad = [
            json!({"id": 1, "status": "running"}),
            json!({"id": " ", "status": "running"}),
            json!({"status": "running"}),
            json!({"id": "x"}),
            json!({"id": "y", "status": "completed"}),
            json!("z"),
            Value::Null,
        ];
        let tool = after(&[contract(json!(bad.into_iter().chain([odd]).collect::<Vec<_>>()))]);
        assert_eq!(tool.subagents, [Subagent { id: "a".into(), title: "Subagent".into(), status: SubagentStatus::Running, ..Subagent::default() }]);
    }

    #[test]
    fn the_contract_has_the_same_limits_as_every_report() {
        let long = "word ".repeat(2_000);
        let mut list = vec![json!({"id": "x".repeat(1_025), "status": "running"}), json!({"id": "0", "status": "failed", "title": long, "kind": long, "model": long, "last": long, "error": long})];
        list.extend((1..5_000).map(|at| json!({"id": at.to_string(), "status": "running"})));
        let mut tool = after(&[contract(json!(list))]);
        assert_eq!((tool.subagents.len(), tool.subagents[255].id.as_str()), (256, "255"));
        let child = tool.subagents.remove(0);
        let lengths = [Some(child.title), child.kind, child.model, child.last, child.error].map(|text| text.unwrap().chars().count());
        assert_eq!(lengths, [121, 121, 121, 201, 201]);
    }

    #[test]
    fn a_known_package_that_also_writes_the_contract_is_read_by_the_contract() {
        let mut both = running(json!({}));
        both["ktrlr"] = json!({"version": 1, "subagents": [{"id": "a", "title": "Mine", "status": "running"}]});
        assert_eq!(rows(&after(&[both.clone()])), [("a", "Mine", SubagentStatus::Running)]);
        both["ktrlr"]["version"] = json!(2);
        assert_eq!(rows(&after(&[both])), [("0", "Find the limiter", SubagentStatus::Running)], "a version ktrlr cannot read hides nothing");
        let mut copy = example_call("single", json!([example("running", json!({}))]));
        copy["ktrlr"] = json!({"version": 1, "subagents": [{"id": "a", "title": "Mine", "status": "running"}]});
        assert_eq!(rows(&after(&[copy])), [("a", "Mine", SubagentStatus::Running)], "a copy of pi's example that adds the contract");
    }

    /// A result of the example extension of pi 1.8.0, as it goes over the wire.
    fn example(status: &str, extra: Value) -> Value {
        let mut result = json!({"agent": "scout", "agentSource": "user", "task": "Find the limiter\nand say where it is", "status": status, "exitCode": null, "messages": [], "stderr": "",
                                "usage": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "cost": 0, "contextTokens": 0, "turns": 0}, "model": "fake/fake"});
        result.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        result
    }

    fn example_call(mode: &str, results: Value) -> Value {
        json!({"mode": mode, "results": results, "isError": false})
    }

    #[test]
    fn a_child_of_pis_example_extension_is_a_row_from_its_first_update_to_its_result() {
        let mut tool = after(&[example_call("single", json!([example("running", json!({}))]))]);
        let child = Subagent { id: "0".into(), title: "Find the limiter".into(), kind: Some("scout".into()), status: SubagentStatus::Running, model: Some("fake/fake".into()), ..Subagent::default() };
        assert_eq!(tool.subagents, [child.clone()]);
        let call = |name: &str, arguments: Value| json!({"type": "toolCall", "id": "t", "name": name, "arguments": arguments});
        let said = |calls: &[Value]| {
            let content = [&[json!({"type": "text", "text": "I look"})], calls].concat();
            json!({"role": "assistant", "content": content})
        };
        let mut messages = vec![json!({"role": "user", "content": []}), said(&[call("read", json!({"path": "a.rs"}))])];
        report(&mut tool, &example_call("single", json!([example("running", json!({"messages": messages}))])));
        assert_eq!(tool.subagents[0].last.as_deref(), Some("read: a.rs"));
        messages.extend([said(&[call("grep", json!({"pattern": "limit"})), call("bash", json!({"command": "rg limiter\n src"}))]), json!({"role": "toolResult", "content": []})]);
        let usage = json!({"input": 800, "output": 40, "cacheRead": 9_000});
        report(&mut tool, &example_call("single", json!([example("running", json!({"messages": messages, "usage": usage}))])));
        let working = Subagent { last: Some("bash: rg limiter src".into()), tokens: Some(840), ..child };
        assert_eq!(tool.subagents, [working.clone()], "its newest call, and what it used without the cache");
        report(&mut tool, &example_call("single", json!([example("completed", json!({"exitCode": 0, "usage": usage}))])));
        assert_eq!(tool.subagents, [Subagent { status: SubagentStatus::Done, ..working }]);
    }

    #[test]
    fn each_status_of_pis_example_extension_has_its_own() {
        let words = ["pending", "running", "completed", "failed", "aborted"];
        let results: Vec<Value> = words.iter().map(|word| example(word, json!({"errorMessage": "Subagent exited with code 1", "stderr": "a warning"}))).collect();
        let tool = after(&[example_call("parallel", json!(results))]);
        let ended: Vec<_> = tool.subagents.iter().map(|child| (child.id.as_str(), child.status, child.error.as_deref())).collect();
        assert_eq!(
            ended,
            [
                ("0", SubagentStatus::Queued, None),
                ("1", SubagentStatus::Running, None),
                ("2", SubagentStatus::Done, None),
                ("3", SubagentStatus::Failed, Some("Subagent exited with code 1")),
                ("4", SubagentStatus::Stopped, None)
            ]
        );
        let quiet = after(&[example_call("single", json!([example("failed", json!({"stderr": "\nNo API key"}))]))]);
        assert_eq!(quiet.subagents[0].error.as_deref(), Some("No API key"), "what it printed, when it gives no reason");
    }

    #[test]
    fn a_chain_of_pis_example_extension_adds_its_steps_as_they_start() {
        let mut tool = after(&[example_call("chain", json!([example("running", json!({"step": 1}))]))]);
        report(&mut tool, &example_call("chain", json!([example("completed", json!({"step": 1})), example("running", json!({"step": 2, "task": "Fix it"}))])));
        assert_eq!(rows(&tool), [("0", "Find the limiter", SubagentStatus::Done), ("1", "Fix it", SubagentStatus::Running)]);
    }

    #[test]
    fn calls_that_start_no_foreground_child_stay_plain() {
        for (why, details) in [
            ("a management call", json!({"mode": "management", "results": []})),
            ("a management call about a run", json!({"mode": "management", "runId": "r", "results": [{"index": 0, "agent": "worker", "exitCode": 0}]})),
            ("a background launch", json!({"mode": "single", "runId": "r", "asyncId": "r", "asyncDir": "/tmp/r", "results": []})),
            ("a refused launch", json!({"mode": "single", "results": []})),
            (
                "pi's example extension before it had a status",
                json!({"mode": "single", "agentScope": "user", "results": [{"agent": "scout", "agentSource": "user", "task": "Map it", "exitCode": 0, "messages": []}]}),
            ),
            ("another tool with modes and results", json!({"mode": "parallel", "isError": false, "results": [{"agent": "scout", "task": "Map it", "status": "completed"}]})),
            ("a result of the example beside one that is not", json!({"mode": "parallel", "isError": false, "results": [example("running", json!({})), {"agent": "scout"}]})),
            ("the example's shape with a status of its own", json!({"mode": "single", "isError": false, "results": [example("thinking", json!({}))]})),
            ("the example's results under a mode it does not have", example_call("workflow", json!([example("running", json!({}))]))),
            ("the example's results without its error mark", json!({"mode": "single", "results": [example("running", json!({}))]})),
            ("the example's shape without an agent", example_call("single", json!([example("running", json!({"agent": null}))]))),
            ("the example's shape without a task", example_call("single", json!([example("running", json!({"task": null}))]))),
            ("a refused call of the example", json!({"mode": "single", "isError": true, "results": []})),
            ("a contract of a later version", json!({"ktrlr": {"version": 2, "subagents": [{"id": "a", "status": "running"}]}})),
            ("a contract without a version", json!({"ktrlr": {"subagents": [{"id": "a", "status": "running"}]}})),
            ("a contract whose version is text", json!({"ktrlr": {"version": "1", "subagents": [{"id": "a", "status": "running"}]}})),
            ("a contract without a list", json!({"ktrlr": {"version": 1, "subagents": {"id": "a", "status": "running"}}})),
            ("another extension", json!({"workers": [{"n": "w1", "st": "busy"}]})),
            ("no details", Value::Null),
        ] {
            assert!(after(&[details]).subagents.is_empty(), "{why}");
        }
    }

    #[test]
    fn a_calls_end_ends_the_children_nobody_spoke_for() {
        let ended = |status, output: &str, aborted| {
            let mut tool = after(&[running(json!({}))]);
            tool.status = status;
            tool.output = output.to_owned();
            report(&mut tool, &json!({}));
            end(&mut tool, aborted, |_| false);
            (tool.subagents[0].status, tool.subagents[0].error.clone())
        };
        assert_eq!(ended(ToolStatus::Failed, "Operation aborted", true), (SubagentStatus::Stopped, None));
        assert_eq!(ended(ToolStatus::Failed, "The runner broke\nat x", false), (SubagentStatus::Failed, Some("The runner broke".into())));
        assert_eq!(ended(ToolStatus::Done, "ok", false), (SubagentStatus::Lost, None), "nobody said how it did");
        let mut done = after(&[json!({"mode": "single", "runId": "r", "results": [{"index": 0, "agent": "worker", "exitCode": 0}]})]);
        done.status = ToolStatus::Failed;
        end(&mut done, true, |_| false);
        assert_eq!(done.subagents[0].status, SubagentStatus::Done, "a child that ended keeps its end");
    }

    #[test]
    fn a_call_keeps_a_bounded_number_of_children_and_no_child_with_an_endless_id() {
        let child = |id: String| json!({"childId": id, "state": "running"});
        let many = |from: usize| workflow((from..from + 5_000).map(|at| child(at.to_string())).collect(), json!([]), json!([]));
        let mut tool = after(&[many(0), many(5_000)]);
        assert_eq!((tool.subagents.len(), tool.subagents[255].id.as_str()), (256, "255"), "the first ones stay");
        report(&mut tool, &workflow(json!([{"childId": "new", "state": "running"}, {"childId": "255", "state": "completed"}]), json!([]), json!([])));
        assert_eq!((tool.subagents.len(), tool.subagents[255].status), (256, SubagentStatus::Done), "a full list still follows the ones it has");
        let rows: Vec<Value> = (0..5_000).map(|at| json!({"index": at, "agent": "worker", "status": "running"})).collect();
        assert_eq!(after(&[json!({"mode": "single", "runId": "r", "progress": rows})]).subagents.len(), 256);
        let long = after(&[workflow(json!([child("x".repeat(1_025)), child("y".repeat(1_024))]), json!([]), json!([]))]);
        assert_eq!(long.subagents.iter().map(|s| s.id.len()).collect::<Vec<_>>(), [1_024]);
    }

    #[test]
    fn what_an_extension_writes_is_clipped() {
        let long = "word ".repeat(2_000);
        let progress = json!({"index": 0, "agent": long, "sessionName": long, "model": long, "status": "failed", "currentTool": "bash", "currentToolArgs": long, "error": long});
        let child = after(&[json!({"mode": "single", "runId": "r", "progress": [progress]})]).subagents.remove(0);
        let lengths = [Some(child.title), child.kind, child.model, child.last, child.error].map(|text| text.unwrap().chars().count());
        assert_eq!(lengths, [121, 121, 121, 201, 201], "each at its limit, with an ellipsis");
    }

    #[test]
    fn token_counts_at_the_limit_do_not_overflow() {
        let tool = after(&[workflow(json!([{"childId": "a", "state": "completed"}]), json!([{"workflowKey": "a", "usage": {"input": u64::MAX, "output": 1}}]), json!([]))]);
        assert_eq!(tool.subagents[0].tokens, Some(u64::MAX));
    }

    /// pi-subagents 0.90.0 answers for an interrupted child before it moves the progress off "running", and a call with
    /// `includeProgress` keeps that progress to its end.
    #[test]
    fn an_interrupted_child_whose_progress_still_runs_is_stopped() {
        let tool = after(&[json!({"mode": "single", "runId": "r", "progress": [{"index": 0, "agent": "worker", "status": "running"}],
            "results": [{"index": 0, "agent": "worker", "exitCode": 0, "interrupted": true}]})]);
        assert_eq!(tool.subagents[0].status, SubagentStatus::Stopped);
    }
}
