//! The rows of the transcript: a message is one row, and neighbouring tool calls and thoughts fold into one line that says what they
//! did, how long they took and how many failed. The rules and the words are the desktop's (`summarize_run` in
//! `src/conversation_view.rs`), with two differences: a call or thought that stands alone is its own row, because a line that folds one line
//! saves nothing on a narrow screen, and a plan never folds.

use crate::chat::{ChatRole, ChatTool, ChatTurn, PERSON_SHELL, ToolState};
use std::ops::Range;

/// Neighbouring tool calls and thoughts, folded into one line.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ChatRun {
    /// The id of its first turn, so the row stays the same while the run grows.
    pub id: String,
    /// "Explored 2 files \u{b7} ran 1 command \u{b7} 20s".
    pub text: String,
    /// How many of its calls failed.
    pub failed: u32,
    /// Something in it still runs.
    pub live: bool,
    /// A call in it waits for the person, so the run shows open.
    pub asks: bool,
    pub turns: Vec<ChatTurn>,
}

#[derive(Clone, Debug, PartialEq, uniffi::Enum)]
pub enum ChatRow {
    Turn { turn: ChatTurn },
    Run { run: ChatRun },
}

impl ChatRow {
    pub fn turns(&self) -> &[ChatTurn] {
        match self {
            ChatRow::Turn { turn } => std::slice::from_ref(turn),
            ChatRow::Run { run } => &run.turns,
        }
    }
}

/// A command the person ran is theirs, and a plan is there to be read: neither folds into the agent's work.
fn folds(turn: &ChatTurn) -> bool {
    match turn.role {
        ChatRole::Thinking => true,
        ChatRole::Tool => turn.tool.as_ref().is_some_and(|t| t.name != PERSON_SHELL && t.plan.is_empty()),
        ChatRole::User | ChatRole::Assistant | ChatRole::Notice => false,
    }
}

/// Where a window of the last `window` turns starts. It never starts inside a run: the run's line would then count only part of it, and
/// its id would change with the window.
pub(crate) fn window_start(turns: &[&ChatTurn], window: usize) -> usize {
    let mut from = turns.len().saturating_sub(window);
    while from > 0 && from < turns.len() && folds(turns[from - 1]) && folds(turns[from]) {
        from -= 1;
    }
    from
}

pub(crate) fn rows_of(turns: &[&ChatTurn]) -> Vec<ChatRow> {
    let mut rows = Vec::new();
    let mut at = 0;
    while at < turns.len() {
        let Range { end, .. } = run_at(turns, at);
        rows.push(match &turns[at..end] {
            [turn] => ChatRow::Turn { turn: (*turn).clone() },
            run => ChatRow::Run { run: run_of(run) },
        });
        at = end;
    }
    rows
}

fn run_at(turns: &[&ChatTurn], at: usize) -> Range<usize> {
    let length = turns[at..].iter().take_while(|t| folds(t)).count().max(1);
    at..at + length
}

fn is_live(turn: &ChatTurn) -> bool {
    turn.streaming || turn.tool.as_ref().is_some_and(|t| matches!(t.state, ToolState::Running | ToolState::Asking))
}

fn run_of(turns: &[&ChatTurn]) -> ChatRun {
    let tools = || turns.iter().filter_map(|t| t.tool.as_ref());
    let live = turns.iter().any(|t| is_live(t));
    let failed = tools().filter(|t| t.state == ToolState::Failed).count() as u32;
    let working: usize = turns.iter().filter(|t| is_live(t)).filter_map(|t| t.tool.as_ref()).map(|t| t.open_subagents as usize).sum();
    let left_open: usize = if live { 0 } else { tools().map(|t| t.open_subagents as usize).sum() };
    let did = overview(tools(), left_open);
    let text = if working > 0 {
        format!("Waiting on {}", plural(working, "subagent", "subagents"))
    } else if live {
        // The live line names the step that runs; the run says only what it did so far.
        if did.is_empty() { "Working".to_owned() } else { did }
    } else {
        let mut text = match (tools().next().is_none(), took(turns), did.is_empty()) {
            (true, Some(took), _) => format!("Thought {took}"),
            (true, None, _) => "Thought".to_owned(),
            (false, Some(took), true) => format!("Worked for {took}"),
            (false, Some(took), false) => format!("{did} \u{b7} {took}"),
            // Transcripts read back from disk carry no times.
            (false, None, true) => "Worked".to_owned(),
            (false, None, false) => did,
        };
        let shells = tools().filter(|t| t.in_background).count();
        let left: Vec<String> = [(left_open, "subagent", "subagents"), (shells, "shell", "shells")].into_iter().filter(|(n, ..)| *n > 0).map(|(n, one, many)| plural(n, one, many)).collect();
        if !left.is_empty() {
            text += &format!(" \u{b7} {} in the background", left.join(", "));
        }
        text
    };
    ChatRun {
        id: turns[0].id.clone(),
        text,
        // A run that waits on subagents says only that, as on the desktop.
        failed: if working > 0 { 0 } else { failed },
        live,
        asks: tools().any(|t| t.state == ToolState::Asking),
        turns: turns.iter().map(|t| (*t).clone()).collect(),
    }
}

/// What the calls did, without the subagents `in_background`, which the line names by themselves.
fn overview<'a>(tools: impl Iterator<Item = &'a ChatTool>, in_background: usize) -> String {
    let (mut files, mut searches, mut commands, mut agents) = (0, 0, 0, 0);
    let mut edited: Vec<&str> = Vec::new();
    for tool in tools {
        match tool.kind.as_str() {
            "read" => files += 1,
            "grep" | "glob" => searches += 1,
            "shell" => commands += 1,
            "agent" => agents += tool.subagents as usize,
            "write" | "edit" => {
                let file = tool.summary.rsplit('/').next().unwrap_or_default();
                if !file.is_empty() && !edited.contains(&file) {
                    edited.push(file);
                }
            }
            _ => {}
        }
    }
    agents = agents.saturating_sub(in_background);
    let explored: Vec<String> = [(files, "file", "files"), (searches, "search", "searches")].into_iter().filter(|(n, ..)| *n > 0).map(|(n, one, many)| plural(n, one, many)).collect();
    let mut parts = Vec::new();
    if !explored.is_empty() {
        parts.push(format!("explored {}", explored.join(", ")));
    }
    if !edited.is_empty() {
        parts.push(format!("edited {}", edited.join(", ")));
    }
    if commands > 0 {
        parts.push(format!("ran {}", plural(commands, "command", "commands")));
    }
    if agents > 0 {
        parts.push(plural(agents, "subagent", "subagents"));
    }
    if let Some(first) = parts.first_mut() {
        first[..1].make_ascii_uppercase();
    }
    parts.join(" \u{b7} ")
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// From the earliest start to the latest end, when the daemon sent both: "20s", "3m 5s", at least a second.
fn took(turns: &[&ChatTurn]) -> Option<String> {
    let start = turns.iter().filter_map(|t| t.at_ms).min()?;
    let end = turns.iter().filter_map(|t| t.ended_ms).max()?;
    let secs = ((end - start) / 1000).max(1);
    Some(match (secs / 60, secs % 60) {
        (0, s) => format!("{s}s"),
        (m, 0) => format!("{m}m"),
        (m, s) => format!("{m}m {s}s"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::turn_of;
    use serde_json::{Value, json};

    fn call(id: &str, name: &str, input: Value, status: &str) -> Value {
        json!({"id": id, "kind": "tool", "tool": {"name": name, "input": input, "status": status}})
    }

    fn said(id: &str, kind: &str) -> Value {
        json!({"id": id, "kind": kind, "text": "words"})
    }

    fn rows(items: &[Value]) -> Vec<ChatRow> {
        let turns: Vec<ChatTurn> = items.iter().filter_map(turn_of).collect();
        rows_of(&turns.iter().collect::<Vec<_>>())
    }

    fn run(items: &[Value]) -> ChatRun {
        match rows(items).as_slice() {
            [ChatRow::Run { run }] => run.clone(),
            other => panic!("not one run: {other:?}"),
        }
    }

    #[test]
    fn neighbouring_calls_and_thoughts_fold_and_everything_else_is_its_own_row() {
        let shapes = |items: &[Value]| rows(items).iter().map(|r| r.turns().iter().map(|t| t.id.clone()).collect::<Vec<_>>().join("+")).collect::<Vec<_>>();
        let bash = |id| call(id, "Bash", json!({"command": "ls"}), "done");
        assert_eq!(shapes(&[said("u", "user"), bash("a"), said("t", "thinking"), bash("b"), said("m", "assistant"), bash("c")]), ["u", "a+t+b", "m", "c"]);
        assert_eq!(shapes(&[bash("a"), call("p", "!", json!({"command": "git log"}), "done"), bash("b")]), ["a", "p", "b"], "the person's own command");
        assert_eq!(shapes(&[bash("a"), call("p", "ExitPlanMode", json!({"plan": "1. Do it"}), "asking")]), ["a", "p"], "a plan");
        let mut inner = bash("s");
        inner["parent"] = json!("a");
        assert_eq!(shapes(&[bash("a"), inner, bash("b")]), ["a+b"], "a subagent's own records");
        assert_eq!(shapes(&[bash("a"), json!({"id": "e", "kind": "assistant", "text": "", "streaming": true}), bash("b")]), ["a+b"], "an answer with no words yet");
    }

    #[test]
    fn a_call_that_a_tool_made_names_it_and_counts_in_the_line() {
        let mut inner = call("a/1", "ls", json!({"path": "src"}), "done");
        inner["tool"]["nested_in"] = json!("a");
        let run = run(&[call("a", "codemode", json!({}), "done"), inner]);
        assert_eq!((run.text.as_str(), run.turns[0].nested_in.as_deref(), run.turns[1].nested_in.as_deref()), ("Explored 1 search", None, Some("a")));
        let tool = run.turns[1].tool.as_ref().unwrap();
        assert_eq!((tool.kind.as_str(), tool.name.as_str(), tool.summary.as_str()), ("glob", "List", "src"));
    }

    #[test]
    fn claudes_listing_names_its_folder_as_pis_does() {
        let tool = turn_of(&call("a", "LS", json!({"path": "src"}), "done")).unwrap().tool.unwrap();
        assert_eq!((tool.name.as_str(), tool.summary.as_str()), ("List", "src"));
    }

    #[test]
    fn the_line_starts_with_what_the_run_did_and_ends_with_the_time() {
        let mut done = vec![
            call("a", "Bash", json!({"command": "bun test"}), "done"),
            call("b", "Read", json!({"file_path": "src/a.ts"}), "done"),
            call("c", "Edit", json!({"file_path": "src/login.ts", "old_string": "a", "new_string": "b"}), "done"),
            call("d", "Edit", json!({"file_path": "src/login.ts", "old_string": "c", "new_string": "d"}), "done"),
            call("e", "Grep", json!({"pattern": "x"}), "done"),
        ];
        assert_eq!(run(&done).text, "Explored 1 file, 1 search \u{b7} edited login.ts \u{b7} ran 1 command", "no times, no time");
        done[0]["started_at"] = json!(1_000);
        done[4]["ended_at"] = json!(186_000);
        assert_eq!(run(&done).text, "Explored 1 file, 1 search \u{b7} edited login.ts \u{b7} ran 1 command \u{b7} 3m 5s");
        let mut unknown = vec![call("a", "mcp__x__y", json!({}), "done"), call("b", "mcp__x__z", json!({}), "done")];
        assert_eq!(run(&unknown).text, "Worked");
        unknown[0]["started_at"] = json!(1_000);
        unknown[1]["ended_at"] = json!(1_200);
        assert_eq!(run(&unknown).text, "Worked for 1s");
        assert_eq!(run(&[said("a", "thinking"), said("b", "thinking")]).text, "Thought");
    }

    #[test]
    fn a_slash_runs_row_says_the_time_of_its_subagents() {
        let mut row = json!({"id": "run-w", "kind": "tool", "started_at": 1_000, "ended_at": 1_000, "tool": {"name": "subagent", "kind": "agent", "status": "done", "input": {},
            "subagents": [{"id": "0", "title": "Say late", "status": "running", "started_at": 1_000}]}});
        assert_eq!(run(&[row.clone(), row.clone()]).text, "Worked \u{b7} 2 subagents in the background");
        row["tool"]["subagents"][0]["status"] = json!("done");
        row["tool"]["subagents"][0]["ended_at"] = json!(20_000);
        assert_eq!(run(&[row.clone(), row]).text, "2 subagents \u{b7} 19s");
    }

    #[test]
    fn the_line_counts_the_calls_that_failed() {
        let bash = |id, status| call(id, "Bash", json!({"command": "x"}), status);
        assert_eq!(run(&[bash("a", "failed"), bash("b", "done"), bash("c", "failed"), bash("d", "denied")]).failed, 2);
    }

    #[test]
    fn a_live_run_says_what_it_did_so_far_or_what_it_waits_on() {
        let bash = |status| call("b", "Bash", json!({"command": "x"}), status);
        let live = run(&[call("a", "Read", json!({"file_path": "a"}), "done"), bash("running")]);
        assert_eq!((live.text.as_str(), live.live, live.asks), ("Explored 1 file \u{b7} ran 1 command", true, false));
        assert!(run(&[bash("done"), bash("asking")]).asks);
        let agents = run(&[bash("failed"), call("t", "Task", json!({"description": "Look"}), "running")]);
        assert_eq!((agents.text.as_str(), agents.failed), ("Waiting on 1 subagent", 0));
        let children = |status| {
            let mut call = call("c", "subagent", json!({}), status);
            call["tool"]["kind"] = json!("agent");
            call["tool"]["subagents"] =
                json!([{"id": "a", "title": "Find it", "status": "running"}, {"id": "b", "title": "Map it", "status": "queued"}, {"id": "c", "title": "Test it", "status": "done"}]);
            call
        };
        assert_eq!(run(&[bash("done"), children("running")]).text, "Waiting on 2 subagents", "by child, a queued one too");
        assert_eq!(run(&[bash("done"), children("done")]).text, "Ran 1 command \u{b7} 1 subagent \u{b7} 2 subagents in the background");
        let mut left = bash("done");
        left["tool"]["background"] = json!({"status": "running"});
        let both = run(&[left.clone(), children("done")]);
        assert_eq!((both.text.as_str(), both.live), ("Ran 1 command \u{b7} 1 subagent \u{b7} 2 subagents, 1 shell in the background", false));
        assert_eq!(run(&[left, bash("done")]).text, "Ran 2 commands \u{b7} 1 shell in the background");
    }

    #[test]
    fn a_window_never_starts_inside_a_run() {
        let mut items = vec![said("u", "user")];
        items.extend((0..10).map(|n| call(&format!("c{n}"), "Bash", json!({"command": "x"}), "done")));
        items.push(said("m", "assistant"));
        let turns: Vec<ChatTurn> = items.iter().filter_map(turn_of).collect();
        let turns: Vec<&ChatTurn> = turns.iter().collect();
        assert_eq!([1, 4, 11, 12, 50].map(|window| window_start(&turns, window)), [11, 1, 1, 0, 0]);
        assert_eq!(window_start(&[], 60), 0);
    }
}
