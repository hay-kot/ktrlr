//! `session.read` for an agent in the conversation view: the conversation's tail as plain text, the way a terminal
//! read gives the screen. An orchestrator reads it to see what the agent does; there is no terminal to read.

use std::sync::Arc;

use ktrlr_ops::agent::conversation::{ConversationStatus, Item, ItemKind, QUESTION_TOOL, ToolKind, ToolStatus};
use ktrlr_ops::agent::sessions::SessionReadOut;
use ktrlr_proto::RpcError;

use super::{agent_in_view, read_history, tool_step};
use crate::Inner;

/// A tool's output shows this many of its last lines, as a TUI shows a folded result.
const OUTPUT_LINES: usize = 3;

/// None when the session's agent shows in its terminal, or `terminal` names another terminal: read that terminal.
/// Reading never starts the session's agent. The earlier turns come from the agent's own history, once
/// (`read_history`): claude's and pi's files, codex's `thread/read`. When that fails, the read holds what this daemon
/// saw and says it is not complete.
pub(crate) fn read(inner: &Arc<Inner>, reference: &str, terminal: Option<&str>, lines: usize) -> Result<Option<SessionReadOut>, RpcError> {
    let Some(slot) = agent_in_view(inner, reference, terminal)? else { return Ok(None) };
    let Some(agent) = slot.agent() else { return Ok(None) };
    read_history(inner, &slot, agent);
    let state = inner.state();
    let conversation = state.conversations.by_key.get(&slot.key);
    let items = conversation.map_or(&[][..], |c| &c.transcript.items[..]);
    let status = conversation.map(|c| c.status).unwrap_or_default();
    let activity = conversation.and_then(|c| c.activity.as_deref());
    let error = conversation.and_then(|c| c.error.as_deref());
    let (text, cut) = render(items, status, activity, error, lines);
    let whole = conversation.is_some_and(|c| c.history_read || c.loaded);
    Ok(Some(SessionReadOut { session: slot.session.id.clone(), terminal: slot.key.agent.clone(), address: slot.key.address(), text, complete: whole && !cut, input: None }))
}

/// The main conversation's entries (a subagent's own entries stay under its call), then a status line, cut to the
/// last `lines` lines. Answers whether it cut anything.
fn render(items: &[Item], status: ConversationStatus, activity: Option<&str>, error: Option<&str>, lines: usize) -> (String, bool) {
    let mut out: Vec<String> = Vec::new();
    for item in items.iter().filter(|i| i.parent.is_none() && i.tool.as_ref().is_none_or(|t| t.nested_in.is_none() || t.kind == Some(ToolKind::Agent))) {
        let before = out.len();
        entry(item, &mut out);
        if out.len() > before {
            out.push(String::new());
        }
    }
    if let Some(error) = error {
        out.push(format!("! {error}"));
    }
    let word = status.session_status().unwrap_or("stopped");
    out.push(match activity {
        Some(activity) => format!("[{word}] {activity}"),
        None => format!("[{word}]"),
    });
    let cut = out.len() > lines;
    let start = out.len().saturating_sub(lines);
    (out[start..].join("\n"), cut)
}

fn entry(item: &Item, out: &mut Vec<String>) {
    match item.kind {
        ItemKind::User => {
            out.extend(item.text.lines().map(|l| format!("> {l}")));
            out.extend(item.images.iter().map(|i| format!("> [image: {}]", i.name)));
        }
        ItemKind::Assistant => {
            out.extend(item.text.lines().map(str::to_owned));
            out.extend(item.images.iter().map(|i| format!("[image: {}]", i.name)));
        }
        // Reasoning is the agent's, not its answer; the status line says when it thinks.
        ItemKind::Thinking => {}
        ItemKind::Notice => out.extend(item.text.lines().map(|l| format!("! {l}"))),
        ItemKind::Event => {
            let summary = item.event.as_ref().map_or_else(|| item.text.lines().next().unwrap_or_default().to_owned(), |e| e.summary.clone());
            out.push(format!("[event] {summary}"));
        }
        ItemKind::Tool => {
            let Some(tool) = &item.tool else { return };
            let state = match tool.status {
                ToolStatus::Running => "",
                ToolStatus::Asking => " (waiting for approval)",
                ToolStatus::Done => "",
                ToolStatus::Failed => " (failed)",
                ToolStatus::Denied => " (declined)",
                // An expired question: its output says so, and its agent went on.
                ToolStatus::Lost if tool.name == QUESTION_TOOL && !tool.output.is_empty() => "",
                ToolStatus::Lost => " (ended with its agent)",
            };
            out.push(format!("* {}{state}", tool_step(&tool.name, &tool.input)));
            let output: Vec<&str> = tool.output.lines().collect();
            let hidden = output.len().saturating_sub(OUTPUT_LINES);
            if hidden > 0 {
                out.push(format!("  ... {hidden} more lines"));
            }
            out.extend(output[hidden..].iter().map(|l| format!("  {l}")));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ktrlr_ops::agent::conversation::ToolCall;

    #[test]
    fn an_expired_question_does_not_read_as_ended_with_its_agent() {
        let read = |output: &str| render(&[tool("ask_person", json!({"questions": [{"question": "Quick?"}]}), output, ToolStatus::Lost)], ConversationStatus::Idle, None, None, 200).0;
        assert!(!read("Expired: nobody answered in time").contains("ended with its agent"));
        assert!(read("").contains("ended with its agent"));
    }
    use serde_json::json;

    fn item(kind: ItemKind, text: &str) -> Item {
        Item {
            id: text.to_owned(),
            kind,
            text: text.to_owned(),
            tool: None,
            event: None,
            images: Vec::new(),
            streaming: false,
            started_at: None,
            ended_at: None,
            parent: None,
            not_sent: None,
            from: None,
        }
    }

    fn tool(name: &str, input: serde_json::Value, output: &str, status: ToolStatus) -> Item {
        Item {
            tool: Some(ToolCall {
                name: name.to_owned(),
                input,
                output: output.to_owned(),
                status,
                request: None,
                kind: None,
                todos: Vec::new(),
                tokens: None,
                background: None,
                subagents: Vec::new(),
                nested_in: None,
                share_ask: None,
                host_only: false,
                reason: None,
                answered_by: None,
            }),
            ..item(ItemKind::Tool, "")
        }
    }

    #[test]
    fn a_conversation_reads_as_turns_tools_and_a_status_line() {
        let items = [
            item(ItemKind::User, "make a file\nplease"),
            item(ItemKind::Thinking, "the person wants a file"),
            tool("Bash", json!({"command": "cargo test"}), "a\nb\nc\nd\ntest result: ok", ToolStatus::Done),
            tool("Write", json!({"file_path": "/x/a.txt"}), "", ToolStatus::Asking),
            Item { parent: Some("toolu_9".into()), ..item(ItemKind::Assistant, "a subagent's own words") },
        ];
        let (text, cut) = render(&items, ConversationStatus::Blocked, Some("Waiting for your answer"), None, 200);
        assert_eq!(
            text,
            "> make a file\n> please\n\n* Running cargo test\n  ... 2 more lines\n  c\n  d\n  test result: ok\n\n* Writing a.txt (waiting for approval)\n\n[blocked] Waiting for your answer"
        );
        assert!(!cut);
    }

    #[test]
    fn a_call_that_a_tool_made_shows_only_when_it_started_subagents() {
        let nested = |name: &str, input, kind| {
            let mut item = tool(name, input, "", ToolStatus::Done);
            let call = item.tool.as_mut().unwrap();
            (call.nested_in, call.kind) = (Some("call_1".into()), Some(kind));
            item
        };
        let items =
            [tool("codemode", json!({"code": "..."}), "", ToolStatus::Done), nested("bash", json!({"command": "cargo test"}), ToolKind::Shell), nested("ask_helpers", json!({}), ToolKind::Agent)];
        let (text, _) = render(&items, ConversationStatus::Idle, None, None, 200);
        assert!(text.contains("codemode") && text.contains("ask_helpers") && !text.contains("cargo test"), "{text}");
    }

    #[test]
    fn a_long_conversation_keeps_its_last_lines_and_says_it_cut() {
        let items: Vec<Item> = (0..10).map(|n| item(ItemKind::Assistant, &format!("answer {n}"))).collect();
        let (text, cut) = render(&items, ConversationStatus::Idle, None, Some("claude exited"), 4);
        assert_eq!(text, "answer 9\n\n! claude exited\n[idle]");
        assert!(cut);
    }
}
