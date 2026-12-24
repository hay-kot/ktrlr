//! The subagents that a pi extension reports in the `details` of its tool call.
//!
//! pi has no subagents of its own: each extension starts them its own way and says what it likes about them. A mapper here
//! knows one package's shape, and a call goes to it by that shape and never by the tool's name, because several packages call
//! their tool `subagent`. A shape nobody knows stays a plain tool call.

use super::THINKING_LEVELS;
use crate::conversation::clip_words;
use ktrlr_ops::agent::conversation::{Subagent, SubagentStatus, ToolCall, ToolStatus};
use serde_json::Value;
use std::collections::BTreeSet;

const MAX_TITLE: usize = 120;
const MAX_LINE: usize = 200;

/// What one report says about one child. Whatever it leaves out keeps its last value.
struct Report {
    id: String,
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
    if !starts_foreground_children(details) {
        return;
    }
    let reports = if details["mode"] == "workflow" { workflow_children(details) } else { indexed_children(details) };
    for report in reports {
        merge(&mut tool.subagents, report);
    }
}

/// Ends the children that are still open when `tool` ends: nothing reports them after it. `aborted` says that a Stop ended it.
pub(super) fn end(tool: &mut ToolCall, aborted: bool) {
    let (status, error) = match tool.status {
        _ if aborted => (SubagentStatus::Stopped, None),
        ToolStatus::Failed => (SubagentStatus::Failed, first_line(&tool.output)),
        _ => (SubagentStatus::Lost, None),
    };
    for child in tool.subagents.iter_mut().filter(|child| child.status.open()) {
        child.status = status;
        child.error.clone_from(&error);
    }
}

/// pi-subagents 0.90.0. pi's own example extension has the same modes and results but no run id, and a background launch
/// (`asyncId`) answers before its children did anything.
fn starts_foreground_children(details: &Value) -> bool {
    matches!(details["mode"].as_str(), Some("single" | "parallel" | "chain" | "workflow")) && details["runId"].is_string() && details["asyncId"].is_null()
}

/// The children of a call that lists them by index, in `progress` while they run and in `results`.
fn indexed_children(details: &Value) -> Vec<Report> {
    let index = |(at, row): (usize, &Value)| row["index"].as_u64().unwrap_or(at as u64);
    let indexes: BTreeSet<u64> = [&details["progress"], &details["results"]].into_iter().flat_map(|list| rows(list).enumerate().map(index)).collect();
    let find = |list: &'_ Value, wanted: u64| rows(list).enumerate().find(|row| index(*row) == wanted).map_or(Value::Null, |(_, row)| row.clone());
    indexes
        .into_iter()
        .map(|at| {
            let (progress, result) = (find(&details["progress"], at), find(&details["results"], at));
            // A running child's result says exit code 0 all along, so it counts only once the progress has ended or gone.
            let status = match progress["status"].as_str().map(status_of) {
                Some(status) if result.is_null() || status.is_none_or(SubagentStatus::open) => status,
                _ if result.is_null() => None,
                _ => Some(result_status(&result)),
            };
            let agent = text(&progress["agent"]).or_else(|| text(&result["agent"]));
            Report {
                id: at.to_string(),
                title: session_title(&progress, agent).or_else(|| session_title(&result, agent)),
                kind: agent.map(|agent| one_line(agent, MAX_TITLE)),
                status,
                last: last_step(&progress),
                error: text(&result["error"]).or_else(|| text(&progress["error"])).and_then(first_line),
                tokens: tokens_of(&progress, &result),
                model: model_of(&progress).or_else(|| model_of(&result)),
            }
        })
        .collect()
}

/// The children of a workflow, which is also what a parallel call runs as. `results` fills in only at the end.
fn workflow_children(details: &Value) -> Vec<Report> {
    rows(&details["workflowChildren"]["children"])
        .filter_map(|child| {
            let id = child["childId"].as_str()?;
            let run = rows(&details["workflow"]["trace"]).filter(|step| step["operation"] == "run" && step["key"] == id).last().unwrap_or(&Value::Null);
            let result = rows(&details["results"]).find(|result| result["workflowKey"] == id).unwrap_or(&Value::Null);
            let agent = text(&child["agent"]).or_else(|| text(&result["agent"]));
            Some(Report {
                id: id.to_owned(),
                title: text(&run["label"]).map(|label| one_line(label, MAX_TITLE)).or_else(|| session_title(child, agent)),
                kind: agent.map(|agent| one_line(agent, MAX_TITLE)),
                status: child["state"].as_str().and_then(status_of),
                last: last_step(&child["activity"]),
                error: text(&result["error"]).or_else(|| text(&run["error"])).and_then(first_line),
                tokens: tokens_of(&child["activity"], result),
                model: model_of(child).or_else(|| model_of(result)),
            })
        })
        .collect()
}

fn merge(children: &mut Vec<Subagent>, report: Report) {
    let at = children.iter().position(|child| child.id == report.id).unwrap_or_else(|| {
        children.push(Subagent { id: report.id.clone(), title: "Subagent".to_owned(), ..Subagent::default() });
        children.len() - 1
    });
    let child = &mut children[at];
    child.status = report.status.unwrap_or(child.status);
    child.error = report.error.filter(|_| child.status == SubagentStatus::Failed);
    child.title = report.title.unwrap_or_else(|| std::mem::take(&mut child.title));
    child.kind = report.kind.or_else(|| child.kind.take());
    child.last = report.last.or_else(|| child.last.take());
    child.tokens = report.tokens.or(child.tokens);
    child.model = report.model.or_else(|| child.model.take());
}

/// None for a word this version of the mapper does not know.
fn status_of(word: &str) -> Option<SubagentStatus> {
    Some(match word {
        "pending" => SubagentStatus::Queued,
        "running" => SubagentStatus::Running,
        "complete" | "completed" => SubagentStatus::Done,
        "failed" | "partial" | "rejected" => SubagentStatus::Failed,
        "paused" | "stopped" => SubagentStatus::Stopped,
        // It goes on without the call, and nothing in the call will say how it ends.
        "detached" => SubagentStatus::Lost,
        _ => return None,
    })
}

fn result_status(result: &Value) -> SubagentStatus {
    if result["stopped"] == true || result["interrupted"] == true {
        SubagentStatus::Stopped
    } else if result["detached"] == true {
        SubagentStatus::Lost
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

/// The model as the conversation's own is written, without the thinking level that pi-subagents puts behind it.
fn model_of(row: &Value) -> Option<String> {
    let model = text(&row["model"])?;
    let model = model.rsplit_once(':').filter(|(_, level)| THINKING_LEVELS.contains(level)).map_or(model, |(model, _)| model);
    Some(one_line(model, MAX_TITLE))
}

/// What a child used, as pi-subagents counts it: input and output, without what came from the cache. The children of a parallel
/// call report only their `usage`, and only at the end.
fn tokens_of(progress: &Value, result: &Value) -> Option<u64> {
    let summed = || Some(result["usage"]["input"].as_u64()? + result["usage"]["output"].as_u64()?);
    let tokens = progress["tokens"].as_u64().or_else(|| result["progressSummary"]["tokens"].as_u64()).or_else(summed);
    tokens.filter(|tokens| *tokens > 0)
}

fn rows(list: &Value) -> impl Iterator<Item = &Value> {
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
        assert_eq!(ended(json!({"detached": true, "exitCode": 0})), (SubagentStatus::Lost, None), "nothing in this call will say how it ends");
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

    #[test]
    fn calls_that_start_no_foreground_child_stay_plain() {
        for (why, details) in [
            ("a management call", json!({"mode": "management", "results": []})),
            ("a management call about a run", json!({"mode": "management", "runId": "r", "results": [{"index": 0, "agent": "worker", "exitCode": 0}]})),
            ("a background launch", json!({"mode": "single", "runId": "r", "asyncId": "r", "asyncDir": "/tmp/r", "results": []})),
            ("a refused launch", json!({"mode": "single", "results": []})),
            ("pi's example extension, which has no run id", json!({"mode": "single", "agentScope": "user", "results": [{"agent": "scout", "exitCode": 0, "messages": []}]})),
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
            end(&mut tool, aborted);
            (tool.subagents[0].status, tool.subagents[0].error.clone())
        };
        assert_eq!(ended(ToolStatus::Failed, "Operation aborted", true), (SubagentStatus::Stopped, None));
        assert_eq!(ended(ToolStatus::Failed, "The runner broke\nat x", false), (SubagentStatus::Failed, Some("The runner broke".into())));
        assert_eq!(ended(ToolStatus::Done, "ok", false), (SubagentStatus::Lost, None), "nobody said how it did");
        let mut done = after(&[json!({"mode": "single", "runId": "r", "results": [{"index": 0, "agent": "worker", "exitCode": 0}]})]);
        done.status = ToolStatus::Failed;
        end(&mut done, true);
        assert_eq!(done.subagents[0].status, SubagentStatus::Done, "a child that ended keeps its end");
    }
}
