//! The handoff of `session.switch`: the message that starts the new agent as a new conversation. It holds a summary
//! of the old one, written by the old agent when it can answer a one-shot prompt, and otherwise a digest the daemon
//! builds from the conversation's items.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ktrlr_ops::agent::conversation::{Item, ItemKind, ToolKind};
use ktrlr_ops::agent::sessions::SwitchSummary;
use spawn::Drain;

use super::write;

/// How long the old agent has to write its summary. The client of `session.switch` waits 60 seconds for the answer,
/// and the switch itself needs a few of them.
pub(super) const SUMMARY_TIMEOUT: Duration = Duration::from_secs(40);

/// What the old agent is asked, once. It is sent as one shell word, so it holds no quote that matters.
pub(super) const SUMMARY_PROMPT: &str = "Write a handoff note for another coding agent that takes over this conversation now. \
Plain text, under 400 words, and use no tools. Cover: what the person asked for, what was done, the files touched, the decisions made, \
the open questions, and the next steps.";

/// The most characters the digest has.
pub(super) const DIGEST_LIMIT: usize = 12_000;

/// The most characters a summary keeps. The prompt asks for 400 words, which is about 3,000.
const SUMMARY_LIMIT: usize = 8_000;

const ASK_LIMIT: usize = 200;
const MAX_ASKS: usize = 15;
const MAX_FILES: usize = 30;
const RECENT_TURNS: usize = 5;
const TURN_LIMIT: usize = 1_500;
const LAST_ANSWER_LIMIT: usize = 2_000;

/// `text` cut to `max` characters, with `...` where it was cut.
fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let kept: String = text.chars().take(max.saturating_sub(3)).collect();
    format!("{kept}...")
}

/// The first line of `text`, cut to `max` characters.
fn first_line(text: &str, max: usize) -> String {
    cut(text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default(), max)
}

fn words(item: &Item) -> Option<&str> {
    let text = item.text.trim();
    (matches!(item.kind, ItemKind::User | ItemKind::Assistant) && !text.is_empty()).then_some(text)
}

/// The files the tool calls read, wrote or edited, each once per action, in the order they first appear. Paths under
/// `cwd` show relative to it.
fn files_touched(items: &[Item], cwd: &str) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for tool in items.iter().filter_map(|item| item.tool.as_ref()) {
        let verb = match tool.kind {
            Some(ToolKind::Write) => "wrote",
            Some(ToolKind::Edit) => "edited",
            Some(ToolKind::Read) => "read",
            _ => continue,
        };
        let input = write::object(&tool.input);
        let Some(path) = write::text_field(&input, &["file_path", "path", "filePath", "notebook_path", "file"]) else { continue };
        let shown = Path::new(path).strip_prefix(cwd).map_or_else(|_| path.to_owned(), |p| p.to_string_lossy().into_owned());
        let line = format!("{verb} {shown}");
        if !seen.contains(&line) {
            seen.push(line);
        }
    }
    seen
}

/// A mechanical summary of `items`, at most `limit` characters: what the person asked, the files touched, the turns
/// just before the end, and the last answer. It is the handoff when the old agent cannot write one.
pub(super) fn digest(items: &[Item], cwd: &str, limit: usize) -> String {
    let messages: Vec<&Item> = items.iter().filter(|item| words(item).is_some()).collect();
    let mut sections: Vec<String> = Vec::new();

    let asks: Vec<String> = messages.iter().filter(|m| m.kind == ItemKind::User).map(|m| first_line(&m.text, ASK_LIMIT)).collect();
    if !asks.is_empty() {
        let mut lines: Vec<String> = asks.iter().take(MAX_ASKS).enumerate().map(|(i, ask)| format!("{}. {ask}", i + 1)).collect();
        if asks.len() > MAX_ASKS {
            lines.push(format!("... and {} more", asks.len() - MAX_ASKS));
        }
        sections.push(format!("What the person asked, in order:\n{}", lines.join("\n")));
    }

    let files = files_touched(items, cwd);
    if !files.is_empty() {
        let mut lines: Vec<String> = files.iter().take(MAX_FILES).map(|f| format!("- {f}")).collect();
        if files.len() > MAX_FILES {
            lines.push(format!("- ... and {} more", files.len() - MAX_FILES));
        }
        sections.push(format!("Files touched:\n{}", lines.join("\n")));
    }

    let last = messages.iter().rposition(|m| m.kind == ItemKind::Assistant);
    let last_answer = last.map(|at| format!("The last answer of the agent:\n{}", cut(messages[at].text.trim(), LAST_ANSWER_LIMIT)));
    let before = &messages[..last.unwrap_or(messages.len())];
    let head_size: usize = sections.iter().map(|s| s.chars().count() + 2).sum::<usize>() + last_answer.as_ref().map_or(0, |s| s.chars().count() + 2);
    let mut room = limit.saturating_sub(head_size + "The last turns before it:\n".len());
    let mut turns: Vec<String> = Vec::new();
    for message in before.iter().rev().take(RECENT_TURNS) {
        let who = if message.kind == ItemKind::User { "Person" } else { "Agent" };
        let turn = format!("{who}: {}", cut(message.text.trim(), TURN_LIMIT.min(room)));
        let size = turn.chars().count() + 1;
        if size > room || room < 20 {
            break;
        }
        room -= size;
        turns.push(turn);
    }
    if !turns.is_empty() {
        turns.reverse();
        let recent = format!("The last turns before it:\n{}", turns.join("\n"));
        sections.push(recent);
    }
    sections.extend(last_answer);
    cut(&sections.join("\n\n"), limit)
}

/// `summary` as it goes in the handoff: trimmed and capped.
pub(super) fn clean_summary(summary: &str) -> Option<String> {
    let text = summary.trim();
    (!text.is_empty()).then(|| cut(text, SUMMARY_LIMIT))
}

/// The first message of the new agent: that this is a continuation, where the old agent's transcript is, and the
/// summary.
pub(super) fn message(from: &str, transcript: Option<&Path>, by: SwitchSummary, body: &str) -> String {
    let what = match by {
        SwitchSummary::Agent => format!("{from}'s own summary of it"),
        SwitchSummary::Digest => "a digest of it".to_owned(),
    };
    let mut text = format!("This session continues a conversation the person had with {from}. They switched it to you. Below is {what}.");
    if let Some(path) = transcript {
        text.push_str(&format!(" {from}'s full transcript is at {}: read it if you need an exact earlier detail.", path.display()));
    }
    text.push_str(&format!("\n\n{body}\n\nTake this as context only. Reply with one short line that you have it, then wait for the person's next message."));
    text
}

/// An empty folder for one summary run to write in, removed when it drops.
pub(super) struct Scratch(std::path::PathBuf);

impl Scratch {
    pub(super) fn new() -> std::io::Result<Self> {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("ktrlr-handoff-{}-{nanos}", std::process::id()));
        std::fs::create_dir(&dir)?;
        Ok(Self(dir))
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A transcript's length before a summary run. The agents only append to their transcripts, so cutting a grown file
/// back to this length leaves it byte for byte as it was.
pub(super) struct KeptLength {
    file: std::path::PathBuf,
    len: Option<u64>,
}

impl KeptLength {
    pub(super) fn of(file: &Path) -> Self {
        Self { file: file.to_owned(), len: std::fs::metadata(file).ok().map(|m| m.len()) }
    }

    pub(super) fn restore(self) {
        let Some(len) = self.len else { return };
        if std::fs::metadata(&self.file).is_ok_and(|m| m.len() > len)
            && let Err(e) = std::fs::OpenOptions::new().write(true).open(&self.file).and_then(|f| f.set_len(len))
        {
            tracing::warn!(file = %self.file.display(), "cannot cut the transcript back after the summary run: {e}");
        }
    }
}

/// Runs `command` with no stdin, and answers what it printed. A run that ends with a failure or outlasts `timeout`
/// is an error, and its process group ends.
pub(super) fn run_bounded(command: &mut Command, timeout: Duration) -> Result<String, String> {
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    super::group::own_group(command);
    let mut child = spawn::spawn(command).map_err(|e| format!("cannot start it: {e}"))?;
    let pid = child.id();
    let out = Drain::start_capped(child.stdout.take(), 4 * SUMMARY_LIMIT);
    let err = Drain::start_capped(child.stderr.take(), 2048);
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            Ok(None) => {
                super::group::kill(pid);
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("it did not finish in {} seconds", timeout.as_secs()));
            }
            Err(e) => return Err(format!("cannot wait for it: {e}")),
        }
    };
    let (stdout, _) = out.finish();
    let (stderr, _) = err.finish();
    if !status.success() {
        let tail = String::from_utf8_lossy(&stderr);
        let tail = tail.trim();
        return Err(if tail.is_empty() { format!("it ended with {status}") } else { format!("it ended with {status}: {}", cut(tail, 300)) });
    }
    Ok(String::from_utf8_lossy(&stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_transcript_grown_by_the_summary_run_is_cut_back_to_its_old_bytes_and_the_scratch_folder_goes() {
        let dir = Scratch::new().unwrap();
        let file = dir.path().join("t.jsonl");
        std::fs::write(&file, "one\ntwo\n").unwrap();
        let kept = KeptLength::of(&file);
        std::fs::OpenOptions::new().append(true).open(&file).and_then(|mut f| std::io::Write::write_all(&mut f, b"summary run\n")).unwrap();
        kept.restore();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "one\ntwo\n");
        KeptLength::of(&dir.path().join("missing")).restore();
        let path = dir.path().to_owned();
        drop(dir);
        assert!(!path.exists());
    }
    use crate::conversation::adapter::item;
    use ktrlr_ops::agent::conversation::{ToolCall, ToolStatus};
    use serde_json::json;

    fn said(kind: ItemKind, id: &str, text: &str) -> Item {
        Item { text: text.into(), ..item(id, kind) }
    }

    fn tool(id: &str, kind: ToolKind, input: serde_json::Value) -> Item {
        Item {
            tool: Some(ToolCall {
                name: format!("{kind:?}"),
                input,
                output: String::new(),
                status: ToolStatus::Done,
                request: None,
                kind: Some(kind),
                todos: Vec::new(),
                tokens: None,
                background: None,
                subagents: Vec::new(),
                nested_in: None,
            }),
            ..item(id, ItemKind::Tool)
        }
    }

    fn conversation() -> Vec<Item> {
        vec![
            said(ItemKind::User, "u1", "add a retry to the fetch\nand keep the tests green"),
            said(ItemKind::Thinking, "t1", "secret thoughts"),
            tool("w1", ToolKind::Read, json!({"file_path": "/work/src/fetch.rs"})),
            tool("w2", ToolKind::Edit, json!({"file_path": "/work/src/fetch.rs"})),
            tool("w3", ToolKind::Edit, json!({"file_path": "/work/src/fetch.rs"})),
            tool("w4", ToolKind::Write, json!({"path": "/elsewhere/notes.txt"})),
            tool("w5", ToolKind::Shell, json!({"command": "cargo test"})),
            said(ItemKind::Assistant, "a1", "Added the retry."),
            said(ItemKind::User, "u2", "now cap it at three tries"),
            said(ItemKind::Assistant, "a2", "Capped at three. Tests pass."),
        ]
    }

    #[test]
    fn the_digest_lists_the_asks_the_files_and_the_last_answer_and_leaves_out_thinking_and_shell_calls() {
        let text = digest(&conversation(), "/work", DIGEST_LIMIT);
        assert!(text.contains("1. add a retry to the fetch\n2. now cap it at three tries"), "an ask is its first line: {text}");
        assert!(text.contains("Files touched:\n- read src/fetch.rs\n- edited src/fetch.rs\n- wrote /elsewhere/notes.txt"), "{text}");
        assert_eq!(text.matches("edited src/fetch.rs").count(), 1, "a repeat shows once");
        assert!(text.ends_with("The last answer of the agent:\nCapped at three. Tests pass."), "{text}");
        assert!(!text.contains("secret thoughts") && !text.contains("cargo test"), "{text}");
    }

    #[test]
    fn the_digest_holds_the_turns_before_the_last_answer_in_order_and_not_the_last_answer_twice() {
        let text = digest(&conversation(), "/work", DIGEST_LIMIT);
        let recent = text.split("The last turns before it:\n").nth(1).expect("a recent section");
        let recent = recent.split("\n\nThe last answer").next().unwrap();
        assert_eq!(recent, "Person: add a retry to the fetch\nand keep the tests green\nAgent: Added the retry.\nPerson: now cap it at three tries");
        assert_eq!(text.matches("Capped at three").count(), 1);
    }

    #[test]
    fn only_the_newest_turns_make_the_recent_section() {
        let mut items = Vec::new();
        for n in 0..25 {
            items.push(said(ItemKind::User, &format!("u{n}"), &format!("ask {n}")));
            items.push(said(ItemKind::Assistant, &format!("a{n}"), &format!("answer {n}")));
        }
        let text = digest(&items, "/work", DIGEST_LIMIT);
        let recent = text.split("The last turns before it:\n").nth(1).unwrap().split("\n\nThe last answer").next().unwrap();
        assert_eq!(recent.lines().count(), RECENT_TURNS);
        assert!(recent.ends_with("Person: ask 24"), "{recent}");
        assert!(text.contains("... and 10 more"), "fifteen asks show and the rest count: {text}");
    }

    #[test]
    fn the_digest_never_outgrows_its_limit_and_keeps_the_end_of_the_conversation() {
        let long = "word ".repeat(5_000);
        let mut items: Vec<Item> = (0..60).flat_map(|n| [said(ItemKind::User, &format!("u{n}"), &long), said(ItemKind::Assistant, &format!("a{n}"), &long)]).collect();
        items.extend((0..100).map(|n| tool(&format!("f{n}"), ToolKind::Read, json!({"file_path": format!("/work/f{n}.rs")}))));
        for limit in [DIGEST_LIMIT, 3_000, 400] {
            let text = digest(&items, "/work", limit);
            assert!(text.chars().count() <= limit, "{limit}: {}", text.chars().count());
        }
        let text = digest(&items, "/work", DIGEST_LIMIT);
        assert!(text.contains("- ... and 70 more"), "{text}");
        assert!(text.contains("The last turns before it:") && text.contains("The last answer of the agent:"), "the head leaves room for the end");
    }

    #[test]
    fn a_conversation_with_no_words_digests_to_nothing_and_one_ask_digests_to_that_ask() {
        assert_eq!(digest(&[], "/work", DIGEST_LIMIT), "");
        assert_eq!(digest(&[said(ItemKind::User, "u", "hello")], "/work", DIGEST_LIMIT), "What the person asked, in order:\n1. hello\n\nThe last turns before it:\nPerson: hello");
    }

    #[test]
    fn a_summary_is_trimmed_and_capped_and_an_empty_one_is_none() {
        assert_eq!(clean_summary("  \n  "), None);
        assert_eq!(clean_summary("  Done.\n").as_deref(), Some("Done."));
        assert_eq!(clean_summary(&"x".repeat(20_000)).unwrap().chars().count(), SUMMARY_LIMIT);
    }

    #[test]
    fn the_message_says_it_continues_the_old_agents_conversation_and_where_its_transcript_is() {
        let with = message("claude", Some(Path::new("/h/.claude/p/1.jsonl")), SwitchSummary::Agent, "BODY");
        assert!(with.starts_with("This session continues a conversation the person had with claude."), "{with}");
        assert!(with.contains("claude's own summary of it") && with.contains("/h/.claude/p/1.jsonl") && with.contains("\n\nBODY\n\n"), "{with}");
        let without = message("gemini", None, SwitchSummary::Digest, "BODY");
        assert!(without.contains("a digest of it") && !without.contains("transcript is at"), "{without}");
    }

    #[cfg(unix)]
    fn sh(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.arg("-c").arg(script);
        command
    }

    #[cfg(unix)]
    #[test]
    fn a_run_has_no_stdin_so_a_program_that_reads_it_to_the_end_finishes() {
        let out = run_bounded(&mut sh("cat >/dev/null; echo the summary"), Duration::from_secs(60)).unwrap();
        assert_eq!(out, "the summary\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_run_is_an_error_with_the_tail_of_its_stderr() {
        let error = run_bounded(&mut sh("echo no login >&2; exit 3"), Duration::from_secs(60)).unwrap_err();
        assert!(error.contains("no login") && error.contains("3"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_run_past_its_timeout_is_an_error_and_ends() {
        let started = Instant::now();
        let error = run_bounded(&mut sh("sleep 300"), Duration::from_millis(200)).unwrap_err();
        assert!(error.contains("did not finish"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(120), "the run ended at its timeout, not with its sleep");
    }
}
