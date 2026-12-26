//! A person's `!command` in the conversation view (`conversation.shell`, t-gl6xmkls). The daemon runs it for every
//! agent, so the run, its cap and its stop are the same whatever the agent is. The agent sees a finished run at the
//! start of the next message (`for_agent`), as claude's own bash mode and pi's `bash` command hand theirs over: a run
//! never starts a turn.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use ktrlr_ops::agent::conversation::{ConversationShellIn, ConversationView, Item, ItemKind, ToolCall, ToolKind, ToolStatus};
use ktrlr_proto::{ErrorKind, RpcError};
use serde_json::json;
use spawn::tree::Tree;

use super::{Agent, ConvKey, adapter, conversation_session, entry, load, now_ms, publish_changed, publish_item, view_of};
use crate::Inner;

/// How much of a run's output the agent gets: Claude Code's own default cap for a bash command's output.
pub(crate) const TO_AGENT: usize = 30_000;
/// How much of a run's output its transcript row keeps.
const IN_ROW: usize = 64 * 1024;
/// How the id of a run's row starts.
pub(super) const ROW: &str = "shell-";
/// How often a running command's row goes out while its output grows.
const PUBLISH_EVERY: Duration = Duration::from_millis(100);

/// The command that runs now in a conversation.
pub(crate) struct Running {
    /// The id of its row.
    pub(super) row: String,
    tree: Tree,
    stopped: Arc<AtomicBool>,
}

/// A finished run the agent has not seen yet.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Run {
    /// The id of its row.
    pub(crate) row: String,
    pub(crate) command: String,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    /// The exit code; none when a signal or a stop ended it.
    pub(crate) code: Option<i32>,
    pub(crate) stopped: bool,
    /// The agent process whose notes hold its row (`host::Link::run`). Those notes go with that process, so a later process
    /// notes the row again.
    pub(crate) noted_in: Option<String>,
}

pub(super) fn shell(inner: &Arc<Inner>, input: ConversationShellIn) -> Result<ConversationView, RpcError> {
    let (slot, agent) = conversation_session(inner, &input.session, input.terminal.as_deref())?;
    // The agent's earlier turns come first, so the row goes after them and a later read does not drop it.
    load(inner, &slot, agent)?;
    let command = input.command.trim().to_owned();
    let mut state = inner.state();
    let conversation = entry(&mut state, &slot.key, agent);
    if conversation.shell.is_some() {
        return Err(RpcError::new(ErrorKind::Conflict, "a command already runs in this conversation").hint("wait for it, or stop it with conversation.interrupt"));
    }
    let mut child = start(&command, &slot.session.path).map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot start the shell: {e}")))?;
    let stopped = Arc::new(AtomicBool::new(false));
    // Unique across daemons, as a message's id is: the next daemon puts the row back from the notes.
    let id = format!("{ROW}{}", sessions::new_uuid());
    conversation.shell = Some(Running { row: id.clone(), tree: Tree::attach(&child), stopped: Arc::clone(&stopped) });
    let item = conversation.transcript.entry(&id, || row(&id, &command)).clone();
    let started_at = conversation.process.as_ref().and_then(|p| p.host.as_ref()).map(|link| link.applied());
    publish_item(&mut state, &slot.key, &item);
    let view = view_of(&state, &slot.key, agent.as_str(), false)?;
    drop(state);

    let (tx, rx) = mpsc::channel();
    for (pipe, is_err) in [(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>), false), (child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>), true)] {
        let Some(mut pipe) = pipe else { continue };
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            while let Ok(n) = pipe.read(&mut buf) {
                if n == 0 || tx.send((is_err, buf[..n].to_vec())).is_err() {
                    break;
                }
            }
        });
    }
    drop(tx);
    let (inner, key) = (Arc::clone(inner), slot.key.clone());
    std::thread::Builder::new()
        .name("conversation-shell".into())
        .spawn(move || {
            let (mut stdout, mut stderr, mut shown) = (Vec::new(), Vec::new(), Vec::new());
            let mut last = Instant::now();
            loop {
                match rx.recv_timeout(PUBLISH_EVERY) {
                    Ok((is_err, bytes)) => {
                        if is_err { &mut stderr } else { &mut stdout }.extend_from_slice(&bytes);
                        shown.extend_from_slice(&bytes);
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
                if last.elapsed() >= PUBLISH_EVERY {
                    last = Instant::now();
                    grow(&inner, &key, &id, &String::from_utf8_lossy(&shown));
                }
            }
            let code = child.wait().ok().and_then(|status| status.code());
            let run = Run {
                row: id.clone(),
                command,
                stdout: String::from_utf8_lossy(&stdout).into_owned(),
                stderr: String::from_utf8_lossy(&stderr).into_owned(),
                code,
                stopped: stopped.load(Ordering::Relaxed),
                noted_in: None,
            };
            finish(&inner, &key, &id, &String::from_utf8_lossy(&shown), run, started_at);
        })
        .map_err(|e| RpcError::new(ErrorKind::Unavailable, format!("cannot watch the command: {e}")))?;
    Ok(view)
}

/// Stops the running command; its watcher ends the row as stopped.
pub(super) fn stop(running: &Running) {
    running.stopped.store(true, Ordering::Relaxed);
    running.tree.kill();
}

/// The login shell runs the command in the session's folder, as the person's own terminal there would, with no input.
fn start(command: &str, folder: &str) -> std::io::Result<std::process::Child> {
    let argv = if cfg!(windows) { crate::powershell::command_argv(&crate::agent_sessions::login_shell(), command) } else { crate::session_setup::argv(&crate::agent_sessions::login_shell(), command) };
    let mut process = Command::new(&argv[0]);
    process.args(&argv[1..]).current_dir(folder).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    spawn::tree::own_tree(&mut process);
    spawn::spawn(&mut process)
}

fn row(id: &str, command: &str) -> Item {
    let tool = ToolCall { name: "!".into(), input: json!({ "command": command }), kind: Some(ToolKind::Shell), status: ToolStatus::Running, ..ToolCall::default() };
    Item { tool: Some(tool), started_at: Some(now_ms()), streaming: true, ..adapter::item(id, ItemKind::Tool) }
}

fn grow(inner: &Arc<Inner>, key: &ConvKey, id: &str, output: &str) {
    let mut state = inner.state();
    let Some(item) = state.conversations.by_key.get_mut(key).and_then(|c| c.transcript.get_mut(id)) else { return };
    let Some(tool) = item.tool.as_mut() else { return };
    let output = cap(output, IN_ROW);
    if tool.output == output {
        return;
    }
    tool.output = output;
    let item = item.clone();
    publish_item(&mut state, key, &item);
}

/// `noted_at` is the agent's log offset when the run started, for a hosted agent: the finished row is kept there for a
/// later daemon's replay.
fn finish(inner: &Arc<Inner>, key: &ConvKey, id: &str, output: &str, mut run: Run, noted_at: Option<u64>) {
    let mut state = inner.state();
    let Some(conversation) = state.conversations.by_key.get_mut(key) else { return };
    conversation.shell = None;
    let ended = ending(&run);
    let failed = run.stopped || run.code != Some(0);
    let Some(item) = conversation.transcript.get_mut(id) else {
        conversation.pending_shell.push(run);
        return;
    };
    item.streaming = false;
    item.ended_at = Some(now_ms());
    if let Some(tool) = item.tool.as_mut() {
        tool.output = cap(&format!("{output}{ended}"), IN_ROW);
        tool.status = if failed { ToolStatus::Failed } else { ToolStatus::Done };
    }
    let item = item.clone();
    let link = conversation.process.as_ref().and_then(|p| p.host.as_ref());
    // A run that began while no agent process ran goes in at its end, the first place in this process's log it can.
    if let (Some(at), Some(link)) = (noted_at.or_else(|| link.map(super::host::Link::applied)), link) {
        link.note_at(&item, at);
        run.noted_in = Some(link.run());
    }
    conversation.pending_shell.push(run);
    super::unsent::keep(inner, &state, key);
    publish_item(&mut state, key, &item);
    publish_changed(&mut state, key);
}

/// The line that says how a run ended, when it did not end well.
fn ending(run: &Run) -> String {
    match (run.stopped, run.code) {
        (true, _) => "\n(stopped)".into(),
        (false, Some(0)) => String::new(),
        (false, Some(code)) => format!("\n(exit code {code})"),
        (false, None) => "\n(ended by a signal)".into(),
    }
}

/// `text` within `max` characters: its start and its end, with a line saying how much was cut between them. The end
/// keeps a build's or a test run's verdict.
pub(crate) fn cap(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_owned();
    }
    let note = format!("\n... {} characters cut ...\n", count - max);
    let half = max / 2;
    let head: String = text.chars().take(half).collect();
    let tail: String = text.chars().skip(count - (max - half)).collect();
    format!("{head}{note}{tail}")
}

/// The line before the runs in pi's words to pi. Words a person typed can look like a run, so only what follows this line reads back as
/// runs (`read_back_words`). Only pi's history is read back that way, so other agents get the words without it.
const WORDS_MARK: &str = "<!-- ktrlr !command runs -->\n";

/// The finished runs as the start of the next message to `agent`: claude's own bash-mode tags, which its history
/// reader turns back into command rows; for any other agent, pi's own words for a run, after `WORDS_MARK` for pi itself.
pub(crate) fn for_agent(agent: Agent, runs: &[Run]) -> String {
    let mark = if matches!(agent, Agent::Pi) && !runs.is_empty() { WORDS_MARK } else { "" };
    let runs: String = runs
        .iter()
        .map(|run| {
            let ended = ending(run).trim().to_owned();
            if matches!(agent, Agent::Claude) {
                let stderr = if ended.is_empty() { cap(&run.stderr, TO_AGENT) } else { format!("{}{ended}", cap(&run.stderr, TO_AGENT)) };
                format!("<bash-input>{}</bash-input>\n<bash-stdout>{}</bash-stdout><bash-stderr>{}</bash-stderr>\n\n", run.command, cap(&run.stdout, TO_AGENT), stderr)
            } else {
                let output = cap(&format!("{}{}", run.stdout, run.stderr), TO_AGENT);
                let ended = if ended.is_empty() { String::new() } else { format!("{ended}\n") };
                let fence = fence_for(&output);
                format!("Ran `{}`\n{fence}\n{}\n{fence}\n{ended}\n", run.command, output.trim_end())
            }
        })
        .collect();
    format!("{mark}{runs}")
}

/// A fence longer than any run of backticks in `output`, so no line of the output closes it.
fn fence_for(output: &str) -> String {
    let longest = output.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    "`".repeat(longest.max(2) + 1)
}

/// A run as claude's history keeps it: the command, its output and its error output.
pub(crate) type ReadRun = (String, String, String);

/// The runs `for_agent` put before a message to claude, read back from its history: each run's row, and the person's
/// words after them. None when the text does not start with a run. A run of claude's own bash mode is two records,
/// the input alone and then the output, and stays with `claude::harness_event`.
pub(crate) fn read_back(text: &str) -> Option<(Vec<ReadRun>, &str)> {
    let mut runs = Vec::new();
    let mut rest = text;
    while let Some(after) = rest.trim_start().strip_prefix("<bash-input>") {
        let (command, after) = after.split_once("</bash-input>")?;
        let (stdout, after) = after.trim_start().strip_prefix("<bash-stdout>")?.split_once("</bash-stdout>")?;
        let (stderr, after) = match after.strip_prefix("<bash-stderr>") {
            Some(after) => after.split_once("</bash-stderr>")?,
            None => ("", after),
        };
        runs.push((command.to_owned(), stdout.to_owned(), stderr.to_owned()));
        rest = after;
    }
    (!runs.is_empty()).then(|| (runs, rest.trim_start()))
}

/// The runs `for_agent` put before a message in pi's words, read back from pi's history as `read_back` does for claude's tags.
/// A run that did not end well has its ending line as its error output, which `history_row` reads.
pub(crate) fn read_back_words(text: &str) -> Option<(Vec<ReadRun>, &str)> {
    let mut runs = Vec::new();
    let mut rest = text.strip_prefix(WORDS_MARK)?;
    while let Some(after) = rest.strip_prefix("Ran `") {
        let (command, fence, after) = command_and_fence(after)?;
        let (output, after) = after.split_once(&format!("\n{fence}\n"))?;
        let (ended, after) = match after.strip_prefix('\n') {
            Some(after) => ("", after),
            None => {
                let (line, after) = after.split_once('\n')?;
                (line, after.strip_prefix('\n')?)
            }
        };
        runs.push((command.to_owned(), output.to_owned(), ended.to_owned()));
        rest = after;
    }
    (!runs.is_empty()).then_some((runs, rest))
}

/// A run's command, the fence of its output and what follows that fence: the command ends at the first backtick whose next line is
/// a fence.
fn command_and_fence(text: &str) -> Option<(&str, &str, &str)> {
    text.match_indices("`\n").find_map(|(at, _)| {
        let line = &text[at + 2..];
        let (fence, after) = line.split_once('\n')?;
        (fence.len() >= 3 && fence.bytes().all(|b| b == b'`')).then_some((&text[..at], fence, after))
    })
}

/// The row of a run read back from history: `for_agent` ends the error output with how a run ended when it did not
/// end well.
pub(crate) fn history_row(id: &str, command: &str, stdout: &str, stderr: &str) -> Item {
    let failed = ["(stopped)", "(ended by a signal)"].iter().any(|end| stderr.ends_with(end)) || stderr.rsplit('\n').next().is_some_and(|last| last.starts_with("(exit code "));
    let output = [stdout.trim_end(), stderr.trim_end()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
    let mut item = row(id, command);
    item.streaming = false;
    item.started_at = None;
    if let Some(tool) = item.tool.as_mut() {
        tool.output = output;
        tool.status = if failed { ToolStatus::Failed } else { ToolStatus::Done };
    }
    item
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn a_windows_command_keeps_its_quotes() {
        let folder = tempfile::tempdir().unwrap();
        let out = start(r##"Write-Output "a 'b' ""c""""##, &folder.path().display().to_string()).unwrap().wait_with_output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), r#"a 'b' "c""#, "{}", String::from_utf8_lossy(&out.stderr));
    }

    fn run(command: &str, stdout: &str, stderr: &str, code: Option<i32>) -> Run {
        Run { row: String::new(), command: command.into(), stdout: stdout.into(), stderr: stderr.into(), code, stopped: false, noted_in: None }
    }

    #[test]
    fn a_long_output_keeps_its_start_and_its_end() {
        assert_eq!(cap("short", 10), "short");
        let text = format!("{}{}", "a".repeat(50), "b".repeat(50));
        let capped = cap(&text, 20);
        assert!(capped.starts_with(&"a".repeat(10)) && capped.ends_with(&"b".repeat(10)), "{capped}");
        assert!(capped.contains("80 characters cut"), "{capped}");
        assert_eq!(cap(&"é".repeat(30), 10).chars().filter(|c| *c == 'é').count(), 10, "it counts characters, not bytes");
    }

    #[test]
    fn pis_words_read_back_into_runs_and_the_words_after_them() {
        let runs = [run("git status", "clean\n", "", Some(0)), run("false", "", "oops\n", Some(1)), run("true", "", "", Some(0))];
        let text = format!("{}fix it", for_agent(Agent::Pi, &runs));
        let (read, words) = read_back_words(&text).unwrap();
        assert_eq!(read, [("git status".into(), "clean".into(), String::new()), ("false".into(), "oops".into(), "(exit code 1)".into()), ("true".into(), String::new(), String::new())]);
        assert_eq!(words, "fix it");
        assert_eq!(read_back_words("Ran `ls` by hand, no fence"), None);
        assert_eq!(read_back_words("just words"), None);
        assert_eq!(read_back_words("Ran `ls`\n```\nfoo\n```\n\nwhat is that?"), None, "typed words without the mark stay words");
    }

    #[test]
    fn output_with_fences_and_backticks_reads_back_whole() {
        for out in ["a\n```\n\nb\n", "a\n```\nb\n", "```\nx\n```\n", "a `b` ````c````\n", "`"] {
            let runs = [run("cat x", out, "", Some(0))];
            let text = format!("{}fix", for_agent(Agent::Pi, &runs));
            let read = read_back_words(&text);
            assert_eq!(read.as_ref().map(|(r, w)| (r[0].1.as_str(), *w)), Some((out.trim_end(), "fix")), "{out:?} -> {read:?}");
        }
    }

    #[test]
    fn claude_gets_its_own_bash_tags_and_other_agents_pis_words() {
        let runs = [run("git status", "clean\n", "", Some(0)), run("false", "", "", Some(1))];
        assert_eq!(
            for_agent(Agent::Claude, &runs),
            "<bash-input>git status</bash-input>\n<bash-stdout>clean\n</bash-stdout><bash-stderr></bash-stderr>\n\n<bash-input>false</bash-input>\n<bash-stdout></bash-stdout><bash-stderr>(exit code 1)</bash-stderr>\n\n"
        );
        assert_eq!(for_agent(Agent::Pi, &runs[..1]), "<!-- ktrlr !command runs -->\nRan `git status`\n```\nclean\n```\n\n");
        assert_eq!(for_agent(Agent::Codex, &runs[1..]), "Ran `false`\n```\n\n```\n(exit code 1)\n\n", "no other agent reads runs back, so only pi gets the mark");
        assert_eq!(for_agent(Agent::Pi, &[]), "");
        let long = run("yes", &"y\n".repeat(TO_AGENT), "", Some(0));
        assert!(for_agent(Agent::Claude, &[long]).contains("characters cut"), "the agent gets at most TO_AGENT characters of a run");
    }

    #[test]
    fn claudes_history_gives_back_the_runs_and_the_words_after_them() {
        let runs = [run("git status", "clean\n", "", Some(0)), run("false", "", "", Some(1))];
        let text = format!("{}what now?", for_agent(Agent::Claude, &runs));
        let (read, words) = read_back(&text).unwrap();
        assert_eq!(read, [("git status".into(), "clean\n".into(), String::new()), ("false".into(), String::new(), "(exit code 1)".into())]);
        assert_eq!(words, "what now?");
        let status = |(command, stdout, stderr): &ReadRun| history_row("x", command, stdout, stderr).tool.unwrap().status;
        assert_eq!((status(&read[0]), status(&read[1])), (ToolStatus::Done, ToolStatus::Failed));
        assert_eq!(read_back("<bash-input>ls</bash-input>"), None, "claude's own bash mode keeps its input record apart");
        assert_eq!(read_back("just words"), None);
    }
}
