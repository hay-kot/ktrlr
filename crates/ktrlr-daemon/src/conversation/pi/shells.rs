//! The shells a pi extension leaves running in the background, past the call that started them. pi has none of its own, so
//! any extension that reports them in this shape gets them (`site/docs/guides/pi-extensions.md`, "Report background shells"):
//! the call's result says that a shell runs on, and a message or an entry of the extension says how shells ended.
//!
//! An extension counts its ids from the start in each pi, so a resumed conversation has the same id more than once. Only the output file
//! tells which shell a report is about.

use std::collections::BTreeMap;

use ktrlr_ops::agent::conversation::{BackgroundStatus, BackgroundTask, EventKind, HarnessEvent, Item, ItemKind, ToolStatus};
use serde_json::Value;

use super::super::{Transcript, adapter, write};
use crate::text::clip_words;

/// The command that stops a shell, with the shell's id behind it, when the extension names no other.
const STOP: &str = "shells kill";
const MAX_ID: usize = 200;
const MAX_TITLE: usize = 80;
const MAX_SUMMARY: usize = 400;

/// The stop commands that extensions named, by the call that started the shell.
pub(in crate::conversation) type StopCommands = BTreeMap<String, String>;

/// Reports of shells that no call has started yet, by output file. pi holds back the results of calls that ran at once until the last one is
/// done, so a shell can end in pi's file before its call says that it runs on.
pub(in crate::conversation) type EarlyEnds = BTreeMap<String, Value>;
const MAX_EARLY_ENDS: usize = 64;

/// How a report says a shell ended.
struct End {
    status: BackgroundStatus,
    words: &'static str,
}

impl End {
    fn of(status: &str) -> Option<End> {
        let (status, words) = match status {
            "completed" => (BackgroundStatus::Completed, "completed"),
            "failed" => (BackgroundStatus::Failed, "failed"),
            "killed" => (BackgroundStatus::Stopped, "was stopped"),
            "timed_out" => (BackgroundStatus::Failed, "timed out"),
            _ => return None,
        };
        Some(End { status, words })
    }
}

/// Takes in the result of call `id`: a shell that runs on, or what a tool that manages shells says of one that ended. Answers the ids of
/// the other items that changed.
pub(super) fn call_ended(items: &mut Transcript, id: &str, details: &Value) -> Vec<String> {
    match (word(&details["jobId"]), details["status"].as_str(), details["fullOutputPath"].as_str()) {
        (Some(job), Some("running"), Some(path)) if !path.is_empty() => start(items, id, job, path, details),
        (None, Some(status), Some(path)) if details["id"].is_string() => {
            let ended = End::of(status).and_then(|end| ended(items, path, &end, details));
            ended.into_iter().filter(|call| call != id).collect()
        }
        _ => Vec::new(),
    }
}

fn start(items: &mut Transcript, id: &str, job: &str, path: &str, details: &Value) -> Vec<String> {
    let known = |item: &Item| item.tool.as_ref().and_then(|tool| tool.background.as_ref()).is_some_and(|task| task.output_file.as_deref() == Some(path));
    if items.get(id).is_none_or(known) {
        return Vec::new();
    }
    // Two shells at work never share an id, so the extension started again and has lost the older one. Stopping that by its id would now
    // stop this one.
    let mut changed = Vec::new();
    for item in &mut items.items {
        if let Some(task) = item.tool.as_mut().and_then(|tool| tool.background.as_mut()).filter(|task| task.running() && task.id == job) {
            task.status = BackgroundStatus::Lost;
            changed.push(item.id.clone());
        }
    }
    if let Some(command) = details["stopCommand"].as_str().map(str::trim).filter(|command| !command.is_empty() && !command.contains(char::is_control)) {
        items.shell_stops.insert(id.to_owned(), command.trim_start_matches('/').to_owned());
    }
    let item = items.get_mut(id).expect("found above");
    let started_at = details["startedAt"].as_u64().or(item.started_at);
    let task = BackgroundTask { id: job.to_owned(), started_at, output_file: Some(path.to_owned()), ..BackgroundTask::default() };
    item.tool.get_or_insert_default().background = Some(task);
    if let Some(early) = items.shell_ends.remove(path) {
        changed.extend(notice(items, &early).into_iter().filter(|other| other != id));
    }
    changed
}

/// Takes in how shells ended, from the `details` of an extension's message or the `data` of an entry it wrote. Answers the ids of the items
/// that changed: the calls, and a row for each end.
pub(super) fn notice(items: &mut Transcript, details: &Value) -> Vec<String> {
    let jobs = details["jobs"].as_array().map_or(std::slice::from_ref(details), Vec::as_slice);
    let mut changed = Vec::new();
    for job in jobs {
        let (Some(end), Some(path)) = (job["status"].as_str().and_then(End::of), job["path"].as_str()) else { continue };
        let Some(call) = ended(items, path, &end, job) else {
            if items.shell_ends.len() < MAX_EARLY_ENDS {
                items.shell_ends.insert(path.to_owned(), job.clone());
            }
            continue;
        };
        changed.push(end_row(items, &call, path, &end));
        changed.push(call);
    }
    changed
}

/// Ends the shell that writes to `path`. A later report of the same end only adds what the first one lacked. Answers its call.
fn ended(items: &mut Transcript, path: &str, end: &End, job: &Value) -> Option<String> {
    let of_path = |item: &&mut Item| item.tool.as_ref().and_then(|tool| tool.background.as_ref()).is_some_and(|task| task.output_file.as_deref() == Some(path));
    let item = items.items.iter_mut().rev().find(of_path)?;
    let task = item.tool.as_mut()?.background.as_mut()?;
    if matches!(task.status, BackgroundStatus::Running | BackgroundStatus::Lost) {
        task.status = end.status;
    }
    let summary = job["summary"].as_str().map(str::trim).filter(|summary| !summary.is_empty());
    let (code, took) = summary.map_or((None, None), |summary| read_summary(summary, &task.id, job["status"].as_str().unwrap_or_default()));
    let timed = job["startedAt"].as_u64().or(task.started_at).zip(job["endedAt"].as_u64()).map(|(start, end)| end.saturating_sub(start));
    task.exit_code = job["exitCode"].as_i64().and_then(|code| i32::try_from(code).ok()).or(task.exit_code).or(code);
    task.duration_ms = timed.or(task.duration_ms).or(took);
    task.summary = summary.map(|summary| clip_words(summary, MAX_SUMMARY)).or(task.summary.take());
    Some(item.id.clone())
}

/// The exit code and the time in a summary such as `shell-1 failed 12s (exit 3): make`. A summary in other words has neither.
fn read_summary(summary: &str, id: &str, status: &str) -> (Option<i32>, Option<u64>) {
    let after = |text: &'_ str, word: &str| text.strip_prefix(word).and_then(|rest| rest.strip_prefix(' ')).map(str::to_owned);
    let Some(rest) = after(summary, id).and_then(|rest| after(&rest, status)) else { return (None, None) };
    let Some((seconds, rest)) = rest.split_once('s').and_then(|(seconds, rest)| Some((seconds.parse::<u64>().ok()?, rest))) else { return (None, None) };
    let code = rest.strip_prefix(" (exit ").and_then(|rest| rest.split_once(')')).and_then(|(code, _)| code.parse().ok());
    (code, Some(seconds.saturating_mul(1000)))
}

/// Puts the row that says how the shell of `call` ended, once. The live record and the session file name it the same.
fn end_row(items: &mut Transcript, call: &str, path: &str, end: &End) -> String {
    let id = format!("shell-end-{}", write::short_hash(path));
    let Some((tool, task)) = items.get(call).and_then(|item| item.tool.as_ref()).and_then(|tool| Some((tool, tool.background.as_ref()?))) else { return id };
    let command = tool.input["command"].as_str().and_then(|command| command.lines().map(str::trim).find(|line| !line.is_empty()));
    let title = command.map_or_else(|| task.id.clone(), |command| format!("\"{}\"", clip_words(command, MAX_TITLE)));
    let code = match (end.status, task.exit_code) {
        (BackgroundStatus::Completed, code) => format!(" (exit code {})", code.unwrap_or(0)),
        (BackgroundStatus::Failed, Some(code)) if end.words == "failed" => format!(" with exit code {code}"),
        _ => String::new(),
    };
    let summary = format!("Background command {title} {}{code}", end.words);
    let text = task.summary.clone().unwrap_or_default();
    let event = HarnessEvent { kind: EventKind::Task, summary, failed: end.status == BackgroundStatus::Failed };
    items.entry(&id, || Item { text, event: Some(event), ..adapter::item(id.clone(), ItemKind::Event) });
    id
}

/// The id and the command line that stop the shell of `call`, without the slash.
pub(super) fn stop_line(items: &Transcript, call: &str) -> Option<String> {
    let task = items.get(call)?.tool.as_ref()?.background.as_ref().filter(|task| task.running())?;
    Some(format!("{} {}", items.shell_stops.get(call).map_or(STOP, String::as_str), task.id))
}

pub(in crate::conversation) fn at_work(items: &Transcript) -> bool {
    running(items).next().is_some()
}

fn running(items: &Transcript) -> impl Iterator<Item = &BackgroundTask> {
    items.items.iter().filter_map(|item| item.tool.as_ref()?.background.as_ref()).filter(|task| task.running())
}

/// The agent's process is gone, and its shells with it. Answers whether one was still running.
pub(in crate::conversation) fn lose(items: &mut Transcript) -> bool {
    let mut lost = false;
    for task in items.items.iter_mut().filter_map(|item| item.tool.as_mut()?.background.as_mut()).filter(|task| task.running()) {
        (task.status, lost) = (BackgroundStatus::Lost, true);
    }
    lost
}

/// Whether an extension's status `text` only counts the shells that the conversation shows itself: `shells (2)`. The extension says it a
/// moment before the result of the call does, so a call at work can be one of them. That holds only for an extension that reports its shells:
/// the count of another one shows nowhere else.
pub(in crate::conversation) fn repeats(items: &Transcript, text: &str) -> bool {
    let Some(count) = text.strip_prefix("shells (").and_then(|rest| rest.strip_suffix(')')).and_then(|count| count.parse::<usize>().ok()) else { return false };
    let tools = || items.items.iter().filter_map(|item| item.tool.as_ref());
    let reported = tools().any(|tool| tool.background.is_some());
    let open_calls = tools().filter(|tool| tool.status == ToolStatus::Running).count();
    count <= running(items).count() + if reported { open_calls } else { 0 }
}

/// An id that can stand in a command line.
fn word(id: &Value) -> Option<&str> {
    id.as_str().filter(|id| !id.is_empty() && id.len() <= MAX_ID && !id.contains(|c: char| c.is_whitespace() || c.is_control()))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::{Fold, FoldApi, list_commands, load};
    use super::*;

    const DIR: &str = "/tmp/pi-shell-jobs-a";

    fn path(n: u32) -> String {
        format!("{DIR}/shell-{n}.log")
    }

    fn call(id: &str, command: &str, at: u64) -> Value {
        json!({"role": "assistant", "timestamp": at, "stopReason": "toolUse", "content": [{"type": "toolCall", "id": id, "name": "bash", "arguments": {"command": command}}]})
    }

    fn started(id: &str, job: &str, path: &str) -> Value {
        let details = json!({"jobId": job, "status": "running", "fullOutputPath": path});
        json!({"role": "toolResult", "toolCallId": id, "toolName": "bash", "isError": false, "content": [{"type": "text", "text": "Command continues in the background"}], "details": details})
    }

    fn job(id: &str, status: &str, path: &str, end: &str) -> Value {
        json!({"id": id, "status": status, "path": path, "summary": format!("{id} {status} {end}: make")})
    }

    fn said(details: Value) -> Value {
        json!({"role": "custom", "customType": "shell-complete", "content": "Background shell finished.", "timestamp": 90, "details": details})
    }

    fn live(messages: &[Value]) -> Transcript {
        let (mut fold, mut items) = (Fold::default(), Transcript::default());
        for message in messages {
            fold.apply(&mut items, &json!({"type": "message_end", "message": message}));
        }
        items
    }

    /// The session file pi writes for `messages`: an extension's message is an entry of its own kind there.
    fn filed(messages: &[Value]) -> String {
        let entries = messages.iter().enumerate().map(|(n, message)| {
            let mut entry = json!({"type": "message", "message": message});
            if message["role"] == "custom" {
                entry = json!({"type": "custom_message", "customType": message["customType"], "content": message["content"], "details": message["details"]});
            }
            entry["id"] = json!(format!("e{n}"));
            entry["parentId"] = n.checked_sub(1).map_or(Value::Null, |parent| json!(format!("e{parent}")));
            format!("{entry}\n")
        });
        entries.collect()
    }

    fn task(items: &Transcript, call: &str) -> BackgroundTask {
        items.get(call).unwrap().tool.as_ref().unwrap().background.clone().unwrap()
    }

    fn stands(items: &Transcript, call: &str) -> (BackgroundStatus, Option<i32>, Option<u64>) {
        let task = task(items, call);
        (task.status, task.exit_code, task.duration_ms)
    }

    fn rows(items: &Transcript) -> Vec<(&str, bool)> {
        items.items.iter().filter_map(|item| item.event.as_ref()).map(|event| (event.summary.as_str(), event.failed)).collect()
    }

    #[test]
    fn a_shell_runs_past_its_call_and_ends_with_a_row() {
        let mut messages = vec![call("a", "npm run dev\n", 1), started("a", "shell-1", &path(1))];
        let running = task(&live(&messages), "a");
        assert_eq!((running.id.as_str(), running.status, running.output_file), ("shell-1", BackgroundStatus::Running, Some(path(1))));
        messages.push(said(json!({"jobs": [job("shell-1", "failed", &path(1), "12s (exit 3)")]})));
        for items in [live(&messages), load(&filed(&messages))] {
            assert_eq!(stands(&items, "a"), (BackgroundStatus::Failed, Some(3), Some(12_000)));
            assert_eq!(rows(&items), [("Background command \"npm run dev\" failed with exit code 3", true)]);
        }
        let id = |items: Transcript| items.items.into_iter().find(|item| item.event.is_some()).unwrap().id;
        assert_eq!(id(live(&messages)), id(load(&filed(&messages))), "a daemon that reads both shows one row");
    }

    #[test]
    fn one_message_ends_several_shells_and_an_older_one_has_its_job_at_the_top() {
        let calls = [call("a", "one", 1), started("a", "shell-1", &path(1)), call("b", "two", 2), started("b", "shell-2", &path(2))];
        let batch = said(json!({"jobs": [job("shell-1", "completed", &path(1), "4s (exit 0)"), job("shell-2", "timed_out", &path(2), "60s (exit 143)")]}));
        let items = live(&[&calls[..], &[batch]].concat());
        assert_eq!(stands(&items, "a"), (BackgroundStatus::Completed, Some(0), Some(4_000)));
        assert_eq!(stands(&items, "b"), (BackgroundStatus::Failed, Some(143), Some(60_000)));
        assert_eq!(rows(&items), [("Background command \"one\" completed (exit code 0)", false), ("Background command \"two\" timed out", true)]);

        let old = [said(json!({"id": "shell-1", "status": "completed", "path": path(1)})), said(job("shell-2", "completed", &path(2), "7s (exit 0)"))];
        let items = load(&filed(&[&calls[..], &old].concat()));
        assert_eq!(stands(&items, "a"), (BackgroundStatus::Completed, None, None), "nothing says how long it ran");
        assert_eq!(stands(&items, "b"), (BackgroundStatus::Completed, Some(0), Some(7_000)));
    }

    #[test]
    fn an_end_that_comes_as_an_entry_counts_live_and_from_the_file_once() {
        let (mut fold, mut items) = (Fold::default(), Transcript::default());
        for message in [call("a", "one", 1), started("a", "shell-1", &path(1))] {
            fold.apply(&mut items, &json!({"type": "message_end", "message": message}));
        }
        let jobs = json!({"jobs": [job("shell-1", "killed", &path(1), "2s (exit 143)")]});
        let written = json!({"type": "custom", "id": "x", "customType": "shell-end", "data": jobs});
        let changed = fold.apply(&mut items, &json!({"type": "entry_appended", "entry": written})).0;
        assert_eq!(changed.len(), 2, "the call and the row: {changed:?}");
        assert_eq!(stands(&items, "a"), (BackgroundStatus::Stopped, Some(143), Some(2_000)));
        let settled = json!({"type": "custom_message", "id": "y", "customType": "shell-complete", "details": jobs});
        fold.apply(&mut items, &json!({"type": "entry_appended", "entry": settled}));
        assert_eq!(rows(&items), [("Background command \"one\" was stopped", false)]);

        let file = filed(&[call("a", "one", 1), started("a", "shell-1", &path(1))]) + &format!("{}\n", json!({"type": "custom", "id": "x", "parentId": "e1", "data": jobs}));
        assert_eq!(task(&load(&file), "a").status, BackgroundStatus::Stopped);
    }

    #[test]
    fn a_result_that_comes_again_does_not_start_an_ended_shell_again() {
        let result = started("a", "shell-1", &path(1));
        let ended = json!({"type": "custom", "id": "x", "customType": "shell-end", "data": {"jobs": [job("shell-1", "completed", &path(1), "1s (exit 0)")]}});
        let (mut fold, mut items) = (Fold::default(), Transcript::default());
        for record in [
            json!({"type": "message_end", "message": call("a", "one", 1)}),
            json!({"type": "tool_execution_end", "toolCallId": "a", "toolName": "bash", "isError": false, "result": {"content": result["content"], "details": result["details"]}}),
            json!({"type": "entry_appended", "entry": ended}),
            json!({"type": "message_end", "message": result}),
        ] {
            fold.apply(&mut items, &record);
        }
        assert_eq!(task(&items, "a").status, BackgroundStatus::Completed);
    }

    #[test]
    fn an_end_said_only_as_the_turn_settles_ends_the_shell() {
        let (mut fold, mut items) = (Fold::default(), live(&[call("a", "one", 1), started("a", "shell-1", &path(1))]));
        let settled = json!({"type": "custom_message", "id": "y", "customType": "shell-complete", "details": {"jobs": [job("shell-1", "completed", &path(1), "1s (exit 0)")]}});
        fold.apply(&mut items, &json!({"type": "entry_appended", "entry": settled}));
        assert_eq!(task(&items, "a").status, BackgroundStatus::Completed);
    }

    #[test]
    fn an_end_entry_before_the_result_of_the_call_counts_from_the_file() {
        let jobs = json!({"jobs": [job("shell-1", "failed", &path(1), "12s (exit 3)")]});
        let entries = [
            json!({"type": "message", "id": "e0", "parentId": null, "message": call("a", "one", 1)}),
            json!({"type": "custom", "id": "e1", "parentId": "e0", "customType": "shell-end", "data": jobs}),
            json!({"type": "message", "id": "e2", "parentId": "e1", "message": started("a", "shell-1", &path(1))}),
        ];
        let file: String = entries.iter().map(|entry| format!("{entry}\n")).collect();
        assert_eq!(stands(&load(&file), "a"), (BackgroundStatus::Failed, Some(3), Some(12_000)));
    }

    #[test]
    fn an_unrelated_open_call_does_not_hide_a_count_the_list_does_not_show() {
        let items = live(&[call("a", "ls", 1)]);
        assert_eq!(items.get("a").unwrap().tool.as_ref().unwrap().status, ToolStatus::Running);
        assert!(!at_work(&items));
        assert!(!repeats(&items, "shells (1)"), "the list shows no shell, so the text must stay");
    }

    #[test]
    fn an_id_that_comes_again_is_another_shell() {
        let other = "/tmp/pi-shell-jobs-b/shell-1.log";
        let first = [call("a", "one", 1), started("a", "shell-1", &path(1))];
        let second = [call("b", "two", 2), started("b", "shell-1", other)];
        let done = said(json!({"jobs": [job("shell-1", "completed", other, "4s (exit 0)")]}));
        let items = live(&[&first[..], &second, &[done.clone()]].concat());
        assert_eq!(task(&items, "a").status, BackgroundStatus::Lost, "a stop by its id would hit the other one");
        assert_eq!(task(&items, "b").status, BackgroundStatus::Completed);
        assert_eq!(stop_line(&items, "a"), None);

        let ended = said(json!({"jobs": [job("shell-1", "failed", &path(1), "1s (exit 1)")]}));
        let items = load(&filed(&[&first[..], &[ended], &second, &[done]].concat()));
        assert_eq!((task(&items, "a").status, task(&items, "b").status), (BackgroundStatus::Failed, BackgroundStatus::Completed));
    }

    #[test]
    fn a_tool_that_kills_a_shell_ends_it_and_the_message_adds_the_rest() {
        let killed =
            json!({"role": "toolResult", "toolCallId": "k", "toolName": "shell_jobs", "isError": false, "content": [], "details": {"id": "shell-1", "status": "killed", "fullOutputPath": path(1)}});
        let still =
            json!({"role": "toolResult", "toolCallId": "o", "toolName": "shell_jobs", "isError": false, "content": [], "details": {"id": "shell-1", "status": "running", "fullOutputPath": path(1)}});
        let mut messages = vec![call("a", "one", 1), started("a", "shell-1", &path(1)), still];
        assert!(at_work(&live(&messages)), "a look at its output does not end it");
        messages.push(killed);
        let items = live(&messages);
        assert_eq!((stands(&items, "a"), rows(&items).len()), ((BackgroundStatus::Stopped, None, None), 0));
        messages.push(said(json!({"jobs": [job("shell-1", "killed", &path(1), "9s (exit 143)")]})));
        let items = live(&messages);
        assert_eq!(stands(&items, "a"), (BackgroundStatus::Stopped, Some(143), Some(9_000)));
        assert_eq!(rows(&items).len(), 1);
    }

    #[test]
    fn a_shell_ends_with_its_pi_and_a_file_that_never_says_how_leaves_it_lost() {
        let messages = [call("a", "one", 1), started("a", "shell-1", &path(1))];
        let mut items = live(&messages);
        assert!(lose(&mut items) && !lose(&mut items));
        assert_eq!(task(&items, "a").status, BackgroundStatus::Lost);
        assert_eq!(task(&load(&filed(&messages)), "a").status, BackgroundStatus::Lost);
    }

    #[test]
    fn the_optional_fields_win_over_the_summary() {
        let mut start = started("a", "shell-1", &path(1));
        start["details"]["startedAt"] = json!(1_000);
        let mut end = job("shell-1", "failed", &path(1), "12s (exit 3)");
        end["exitCode"] = json!(7);
        end["endedAt"] = json!(3_500);
        let items = load(&filed(&[call("a", "one", 1), start, said(json!({"jobs": [end]}))]));
        assert_eq!(stands(&items, "a"), (BackgroundStatus::Failed, Some(7), Some(2_500)));
        assert_eq!(task(&items, "a").started_at, Some(1_000));
    }

    #[test]
    fn a_summary_in_other_words_gives_no_code_and_no_time() {
        for summary in ["the build broke", "shell-1 failed", "shell-1 failed fast: make", "shell-10 failed 3s (exit 1): make", ""] {
            assert_eq!(read_summary(summary, "shell-1", "failed"), (None, None), "{summary}");
        }
        assert_eq!(read_summary("shell-1 failed 3s: make (exit 1)", "shell-1", "failed"), (None, Some(3_000)), "the command is not the exit code");
    }

    #[test]
    fn details_of_another_shape_start_and_end_nothing() {
        let result = |details: Value| json!({"role": "toolResult", "toolCallId": "a", "toolName": "bash", "isError": false, "content": [], "details": details});
        for details in [
            json!({"fullOutputPath": "/tmp/x"}),
            json!({"jobId": "shell-1", "status": "running"}),
            json!({"jobId": "shell-1", "status": "completed", "fullOutputPath": "/tmp/x"}),
            json!({"jobId": "a b", "status": "running", "fullOutputPath": "/tmp/x"}),
            json!({"jobId": 1, "status": "running", "fullOutputPath": "/tmp/x"}),
            Value::Null,
        ] {
            assert_eq!(live(&[call("a", "ls", 1), result(details.clone())]).get("a").unwrap().tool.as_ref().unwrap().background, None, "{details}");
        }
        let messages = [call("a", "one", 1), started("a", "shell-1", &path(1))];
        for details in [json!({"jobs": [job("shell-1", "completed", "/tmp/other", "1s")]}), json!({"jobs": [job("shell-1", "pondering", &path(1), "1s")]}), json!({"jobs": 3}), Value::Null] {
            let items = live(&[&messages[..], &[said(details.clone())]].concat());
            assert_eq!((task(&items, "a").status, rows(&items).len()), (BackgroundStatus::Running, 0), "{details}");
        }
    }

    #[test]
    fn a_status_text_that_only_counts_the_shells_shown_repeats_them() {
        let messages = [call("a", "one", 1), started("a", "shell-1", &path(1))];
        let mut items = live(&messages);
        assert!(repeats(&items, "shells (1)"));
        for text in ["shells (2)", "shells", "tests (1)", "shells (1) and more", "shells (one)"] {
            assert!(!repeats(&items, text), "{text}");
        }
        lose(&mut items);
        assert!(!repeats(&items, "shells (1)"), "one that the conversation does not show");
        items.get_mut("a").unwrap().tool.as_mut().unwrap().status = ToolStatus::Running;
        assert!(repeats(&items, "shells (1)"), "the call is about to say so");
    }

    fn with_commands(names: &[&str]) -> Fold {
        let mut fold = Fold::default();
        let commands: Vec<Value> = names.iter().map(|name| json!({"name": name, "source": "extension"})).collect();
        let id = list_commands()["id"].clone();
        fold.apply(&mut Transcript::default(), &json!({"type": "response", "id": id, "command": "get_commands", "success": true, "data": {"commands": commands}}));
        fold
    }

    #[test]
    fn a_stop_runs_the_command_of_the_extension_once_and_is_no_message() {
        let mut items = live(&[call("a", "one", 1), started("a", "shell-1", &path(1))]);
        let mut fold = with_commands(&["shells"]);
        let sent = fold.stop_task(&items, "a").unwrap();
        assert_eq!((sent.len(), sent[0]["type"].as_str(), sent[0]["message"].as_str()), (1, Some("prompt"), Some("/shells kill shell-1")));
        assert_eq!(fold.message_text(&sent[0]), None, "the person said nothing");
        assert!(fold.stop_task(&items, "a").unwrap().is_empty(), "it is on its way");
        let answer = json!({"type": "response", "command": "prompt", "id": sent[0]["id"], "success": true, "data": {"disposition": "handled"}});
        let (changed, signal, replies) = fold.apply(&mut items, &answer);
        assert!(changed.is_empty() && signal == super::super::Signal::None && replies.is_empty());
        assert!(fold.stop_task(&items, "a").unwrap().is_empty(), "pi took it, and the end comes later");
        fold.apply(&mut items, &json!({"type": "message_end", "message": said(json!({"jobs": [job("shell-1", "killed", &path(1), "2s (exit 143)")]}))}));
        assert_eq!(fold.stop_task(&items, "a"), Ok(Vec::new()), "nothing runs");
    }

    #[test]
    fn a_stop_that_pi_cannot_take_says_why() {
        let items = live(&[call("a", "one", 1), started("a", "shell-1", &path(1))]);
        assert!(Fold::default().stop_task(&items, "a").is_err(), "pi has not listed its commands");
        assert!(with_commands(&["other"]).stop_task(&items, "a").unwrap_err().contains("/shells"), "pi would send it to the model");
    }

    #[test]
    fn a_stop_that_throws_shows_in_the_conversation_and_can_be_sent_again() {
        let mut items = live(&[call("a", "one", 1), started("a", "shell-1", &path(1))]);
        let mut fold = with_commands(&["shells"]);
        let sent = fold.stop_task(&items, "a").unwrap();
        let threw = json!({"type": "extension_error", "extensionPath": "command:shells", "event": "command", "error": "Unknown shell job: shell-1"});
        let changed = fold.apply(&mut items, &threw).0;
        assert_eq!(items.get(&changed[0]).unwrap().text, "pi did not stop the background shell: Unknown shell job: shell-1");
        fold.apply(&mut items, &json!({"type": "response", "command": "prompt", "id": sent[0]["id"], "success": true, "data": {"disposition": "handled"}}));
        let again = fold.stop_task(&items, "a").unwrap();
        assert_ne!(again[0]["id"], sent[0]["id"]);
        let mut later = with_commands(&["shells"]);
        later.replay_sent(&again[0]);
        assert_ne!(later.stop_task(&items, "a").unwrap()[0]["id"], again[0]["id"], "a daemon that takes over counts on");
    }

    #[test]
    fn an_extension_can_name_its_own_stop_command() {
        let mut start = started("a", "j7", &path(1));
        start["details"]["stopCommand"] = json!("/jobs-stop");
        let items = live(&[call("a", "one", 1), start]);
        assert_eq!(with_commands(&["jobs-stop"]).stop_task(&items, "a").unwrap()[0]["message"], "/jobs-stop j7");
    }
}
