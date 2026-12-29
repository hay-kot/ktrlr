//! A conversation agent that outlives the daemon (t-ftjxpzfc). The daemon restarts on every ktrlr update, and an agent
//! that is its child dies with it, a turn in flight included. A hosted agent runs under a small detached `/bin/sh`
//! instead, in a folder of its own under the data home: it reads its stdin from a FIFO the host keeps open, appends its
//! stdout to a log, and leaves its exit code in a file. A daemon writes to the FIFO and tails the log by offset, so the
//! next daemon replays the log from the start and goes on live with no gap (`reattach_all`).
//!
//! hc was the first idea and does not fit: its terminals are PTYs, and it hands back a rendered screen and a capped
//! history, not the program's bytes from an offset (the design doc, `conversation-survives-restart`). The host is
//! plain sh so it needs no binary of ours, and an in-process test daemon hosts the same way a real one does.
//!
//! Unix only: elsewhere an agent stays a child of the daemon and ends with it.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use std::sync::atomic::{AtomicU64, Ordering};

use ktrlr_ops::agent::conversation::Item;
use ktrlr_proto::{ErrorKind, RpcError};
use sessions::AgentState;

use super::cut_switch::{Replaces, Stays};
use super::input::{AgentInput, Pipe};
use super::{Agent, ConvKey, Draft};
use crate::{Inner, agent_rows};

/// What a daemon needs to find a hosted agent again, written beside it once it runs.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct Meta {
    pub session: String,
    /// The name of the agent the process runs for. A host an earlier daemon started before agents had names has none:
    /// `reattach_all` gives it the name of the session's oldest agent that is not closed.
    pub terminal: Option<String>,
    pub agent: String,
    /// The host's pid, which leads the process group of the host and the agent.
    pub pid: u32,
    /// The conversation id the agent's transcript had when the process started, and that file's length then: a
    /// reattach reads the history up to there and replays the log for the rest, so no turn shows twice.
    pub history_id: Option<String>,
    pub history_len: u64,
    /// Where in the log a reattach starts its replay: the history up to `history_len` holds what came before
    /// (`Link::compact`).
    #[serde(default)]
    pub replay_from: u64,
    /// Every daemon that read the log kept the times it saw (`Noted::time`): a record with none came while no daemon ran, or
    /// moved no time. False for a host that a daemon from before those notes started.
    #[serde(default)]
    pub keeps_times: bool,
    /// The agent this one takes over from, until its `session.switch` is over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<Replaces>,
    /// The daemon that started the host. The `owner` file names the one that had it last: another one kept the agent.
    #[serde(default)]
    pub started_by: u32,
}

/// What a conversation learned from records before `Meta::replay_from`, which a replay from there no longer reads: the
/// agent's models, commands, modes and context use.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Kept {
    pub models: Vec<ktrlr_ops::agent::conversation::ModelChoice>,
    pub commands: Vec<ktrlr_ops::agent::conversation::CommandChoice>,
    pub modes: Vec<ktrlr_ops::agent::conversation::ModeInfo>,
    pub seen_model: Option<String>,
    pub seen_effort: Option<String>,
    pub context_used: Option<u64>,
    pub context_window: Option<u64>,
    /// What the agent's extensions show. An extension says it once, so nothing after `replay_from` repeats it.
    #[serde(default)]
    pub statuses: BTreeMap<String, String>,
    #[serde(default)]
    pub widgets: BTreeMap<String, String>,
    /// The times of the tool calls, by item id: the agent's transcript has none.
    #[serde(default)]
    pub times: BTreeMap<String, RunTimes>,
    /// The calls and rows of background subagents (`pi::background::kept`).
    #[serde(default)]
    pub background: Vec<ktrlr_ops::agent::conversation::Item>,
    /// Where the transcripts of subagents are (`pi::background::Runs::sources`).
    #[serde(default)]
    pub transcripts: super::pi::background::Sources,
}

/// When a tool call and each of its subagents started and ended.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct RunTimes {
    pub started_at: Option<u64>,
    pub ended_at: Option<u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub subagents: BTreeMap<String, (Option<u64>, Option<u64>)>,
}

/// What `Link::compact` kept, for a reattach that replays from `Meta::replay_from`.
pub(super) fn read_kept(dir: &Path) -> Option<Kept> {
    serde_json::from_slice(&std::fs::read(dir.join("kept.json")).ok()?).ok()
}

/// A hosted agent that just started.
pub(super) struct Started {
    pub stdin: AgentInput,
    pub pid: u32,
    pub link: Link,
}

/// A daemon's hold on a hosted agent: its folder, and how much of its log the daemon has applied.
#[derive(Clone)]
pub(super) struct Link {
    pub dir: PathBuf,
    applied: Arc<AtomicU64>,
    /// Where a reattach would start its replay (`Meta::replay_from`).
    from: Arc<AtomicU64>,
}

/// What the daemon did that the agent's log does not hold, kept with the log offset it came at, so a replay puts it
/// back there: an item the daemon made itself (the person's message), or a record it sent the agent.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Noted {
    at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    item: Option<Item>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sent: Option<serde_json::Value>,
    /// The record noted just before went into the FIFO whole.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    wrote: bool,
    /// What the person sent, beside its `item`: a message with a draft and no `message` note never reached the agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    draft: Option<Draft>,
    /// The item of the person's message that the record of this `wrote` completed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    /// The item of a message that was given back as not sent, so it is no part of what a replay brings back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gone: Option<String>,
    /// The row that moved to the end of the conversation: one of a message sent during a replay, which went out only at its end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last: Option<String>,
    /// When the daemon applied the record that starts at `at` (ms since the epoch), kept when an item or a subagent started or
    /// ended with it: pi's and codex's records carry no time of their own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    time: Option<u64>,
}

impl Link {
    pub(super) fn new(dir: PathBuf, from: u64) -> Link {
        Link { dir, applied: Arc::new(AtomicU64::new(from)), from: Arc::new(AtomicU64::new(from)) }
    }

    /// Names the process: its folder is its own (`folder`) and stays while it runs.
    pub(super) fn run(&self) -> String {
        self.dir.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
    }

    /// Moves where a reattach starts its replay up to now, once the log has grown `after` bytes past the last start:
    /// the agent's transcript, read up to `history`'s length, then holds everything before. Called at an idle send,
    /// when claude or pi has written the last turn to its transcript and its fold is at rest. The log itself stays
    /// whole; only the replay gets shorter. Answers whether it moved.
    pub(super) fn compact(&self, history: (Option<String>, u64), kept: &Kept, after: u64) -> bool {
        let applied = self.applied();
        if applied.saturating_sub(self.from.load(Ordering::SeqCst)) < after || history.0.is_none() || history.1 == 0 {
            return false;
        }
        let Some(mut meta) = read_meta(&self.dir) else { return false };
        (meta.history_id, meta.history_len, meta.replay_from) = (history.0, history.1, applied);
        let written = crate::paths::write_atomic(&self.dir.join("kept.json"), serde_json::to_vec(kept).expect("kept is JSON")).and_then(|()| write_meta(&self.dir, &meta));
        match written {
            Ok(()) => {
                self.from.store(applied, Ordering::SeqCst);
                true
            }
            Err(e) => {
                tracing::warn!(dir = %self.dir.display(), "cannot move the replay start of the agent's log: {e}");
                false
            }
        }
    }

    /// Keeps that the switch to this agent is over (`Meta::replaces`).
    pub(super) fn switch_over(&self) {
        end_switch(&self.dir);
    }

    /// Keeps `item` for a later daemon's replay at log offset `at`. Best effort: a lost note costs that daemon one row, not the turn. A row that took a while to finish (a `!command`)
    /// goes back where it started.
    pub(super) fn note_at(&self, item: &Item, at: u64) {
        self.keep(&Noted { at, item: Some(item.clone()), ..Noted::default() });
    }

    /// Keeps the person's message `item` with what it takes to send it again.
    pub(super) fn note_message(&self, item: &Item, draft: &Draft) {
        self.keep(&Noted { at: self.applied(), item: Some(item.clone()), draft: Some(draft.clone()), ..Noted::default() });
    }

    /// Keeps that the row `id` moved to the end.
    pub(super) fn note_last(&self, id: &str) {
        self.keep(&Noted { at: self.applied(), last: Some(id.to_owned()), ..Noted::default() });
    }

    /// Keeps that the message `id` was given back to the person.
    pub(super) fn note_gone(&self, id: &str) {
        self.keep(&Noted { at: self.applied(), gone: Some(id.to_owned()), ..Noted::default() });
    }

    /// Keeps that the record the reader applies now came at `time`.
    pub(super) fn note_time(&self, time: u64) {
        self.keep(&Noted { at: self.noting_offset(), time: Some(time), ..Noted::default() });
    }

    /// How much of the agent's log the daemon has applied.
    pub(super) fn applied(&self) -> u64 {
        self.applied.load(Ordering::SeqCst)
    }

    /// How much the agent has written, also what the daemon has not applied yet and what it wrote to its stderr.
    pub(super) fn said(&self) -> u64 {
        ["out", "err"].iter().filter_map(|name| std::fs::metadata(self.dir.join(name)).ok()).map(|file| file.len()).sum()
    }

    /// Keeps a record sent to the agent for a later daemon's replay, at the offset the fold had applied when it was
    /// made: a codex reply names its request only by id, so the replay needs the request to make sense of it.
    pub(super) fn note_sent(&self, record: &serde_json::Value, at: u64) {
        self.keep(&Noted { at, sent: Some(record.clone()), ..Noted::default() });
    }

    /// Keeps that the record noted last went in whole, and with it the person's message `message`.
    pub(super) fn note_wrote(&self, at: u64, message: Option<&str>) {
        self.keep(&Noted { at, wrote: true, message: message.map(str::to_owned), ..Noted::default() });
    }

    /// The offset a record made now is noted at. Taken on the thread that makes it, since a reply's is the reader's own.
    pub(super) fn noting_offset(&self) -> u64 {
        REPLY_OFFSET.with(Cell::get).unwrap_or_else(|| self.applied())
    }

    fn keep(&self, noted: &Noted) {
        use std::io::Write;
        let mut line = serde_json::to_vec(noted).expect("a note is JSON");
        line.push(b'\n');
        let written = std::fs::OpenOptions::new().create(true).append(true).open(self.dir.join("noted")).and_then(|mut f| f.write_all(&line));
        if let Err(e) = written {
            tracing::warn!(dir = %self.dir.display(), "cannot keep the message for a replay: {e}");
        }
    }
}

thread_local! {
    /// Set on the reader while it applies a line: a record the apply writes (a reply to the line) is noted at the offset
    /// before the line, as the replay expects. The line's own offset is stored under the state lock, so a send that notes
    /// its place there sees the line in the transcript; a reply made by the line must not see it as applied.
    static REPLY_OFFSET: Cell<Option<u64>> = const { Cell::new(None) };
}

fn with_reply_offset<T>(at: u64, apply: impl FnOnce() -> T) -> T {
    REPLY_OFFSET.with(|c| c.set(Some(at)));
    let out = apply();
    REPLY_OFFSET.with(|c| c.set(None));
    out
}

/// Whether the last record a daemon began to send has no mark that it went into the FIFO whole: that daemon died
/// during the write, and the agent may hold the start of a line that the next record would run into. Also true when it
/// died between a whole write and its mark, which costs one blank line.
fn cut_mid_record(dir: &Path) -> bool {
    let text = std::fs::read_to_string(dir.join("noted")).unwrap_or_default();
    let notes = text.lines().filter_map(|line| serde_json::from_str::<Noted>(line).ok());
    notes.filter(|n| n.sent.is_some() || n.wrote).last().is_some_and(|n| !n.wrote)
}

/// Whether the agent never got `request`, the last record a daemon noted, which has no mark that it went in (`cut_mid_record`). A record is noted
/// before it goes, and the first one goes only once the new process reads, so a daemon can be gone in between. An answer in
/// the log says that the agent has it. One that it has and did not answer yet counts as lost too.
fn is_lost(dir: &Path, request: &serde_json::Value) -> bool {
    let is_answer = |line: &[u8]| serde_json::from_slice::<serde_json::Value>(line).is_ok_and(|r| r["method"].is_null() && !r["id"].is_null() && r["id"] == request["id"]);
    request["method"].is_string() && !std::fs::read(dir.join("out")).unwrap_or_default().split(|b| *b == b'\n').any(is_answer)
}

/// What opens an agent's conversation. It waits forever without one of them, and only the daemon can send it.
const OPENING: [&str; 6] = ["initialize", "initialized", "thread/start", "thread/resume", "session/new", "session/load"];

/// The notes a replay from log offset `from` puts back: earlier ones are in the transcript's history. The second is the last record, when the
/// agent never got it and needs it to open its conversation. It goes out again as it was, with its id: when the agent
/// had it after all, the first answer counts and the second names no request. An ACP load goes to a new process instead
/// (`SentBefore::loads_again`). Any other lost request is left out.
fn read_noted(dir: &Path, from: u64) -> (std::collections::VecDeque<Noted>, Option<serde_json::Value>) {
    let text = std::fs::read_to_string(dir.join("noted")).unwrap_or_default();
    let mut noted: Vec<Noted> = text.lines().filter_map(|line| serde_json::from_str::<Noted>(line).ok()).filter(|n| n.at >= from).collect();
    let last = noted.iter().rposition(|n| n.sent.is_some() || n.wrote);
    let mut again = None;
    if let Some(last) = last.filter(|last| !noted[*last].wrote && noted[*last].sent.as_ref().is_some_and(|request| is_lost(dir, request))) {
        again = noted[last].sent.clone().filter(|request| OPENING.iter().any(|method| request["method"] == *method));
        if again.is_none() {
            noted.remove(last);
        }
    }
    noted.sort_by_key(|n| n.at);
    (noted.into(), again)
}

/// How long a host waits for a daemon after its own one is gone. A daemon restart takes seconds; a daemon that
/// never comes back must not leave agents running forever.
pub(super) const ORPHAN_SECS: u64 = 15 * 60;

/// The host. Its arguments: the folder, the orphan timeout in seconds, then the agent's argv. A watcher in the
/// background ends the whole group when the folder goes (its conversation was dropped, or a test's home was removed),
/// when the process `KTRLR_DAEMON_EXIT_WITH` names is gone (a dev daemon ends with its app, a test daemon with its test), or when
/// no live daemon has owned it for the timeout. fd 3 keeps a writer on the FIFO, so the agent never reads an end of
/// input while no daemon writes.
///
/// A SIGTERM goes to the whole group. The host waits for the agent all the same, so its own end says that the agent ended and what is left of
/// the group can go. Its trap runs a command: a signal it ignored would be ignored in the agent too. Until the agent starts, the signal
/// ends the host. The watcher finishes an end (`end`) whose daemon is gone, with no second SIGTERM: an agent can take that as "at once".
#[cfg(unix)]
const HOST: &str = r#"D=$1; orphan=$2; shift 2
exec 3<>"$D/in"
(
  trap '' TERM
  idle=0
  while [ -d "$D" ]; do
    if [ -e "$D/ending" ]; then sleep 2; kill -KILL 0; fi
    owner=
    read -r owner < "$D/owner" 2>/dev/null
    if [ -n "$owner" ] && kill -0 "$owner" 2>/dev/null; then idle=0; else idle=$((idle + 2)); fi
    [ "$idle" -ge "$orphan" ] && break
    if [ -n "$KTRLR_DAEMON_EXIT_WITH" ] && ! kill -0 "$KTRLR_DAEMON_EXIT_WITH" 2>/dev/null; then break; fi
    sleep 2
  done
  kill -TERM 0
  sleep 2
  kill -KILL 0
) </dev/null >/dev/null 2>&1 &
watcher=$!
trap : TERM
"$@" <"$D/in" >>"$D/out" 2>>"$D/err" 3>&-
code=$?
kill "$watcher" 2>/dev/null
printf '%s\n' "$code" >"$D/exit.part" && mv "$D/exit.part" "$D/exit"
"#;

/// Whether `agent`'s process runs hosted, so it outlives the daemon.
pub(super) fn hosts(agent: Agent) -> bool {
    cfg!(unix) && agent.adapter().runs_hosted()
}

fn root(inner: &Inner) -> PathBuf {
    inner.options.paths.data_home.join("conversation-hosts")
}

/// A folder per process, not per conversation: a stopped process's tail removes its folder once the process ends,
/// which can be after the next process of the same conversation started.
fn folder(inner: &Inner, key: &ConvKey) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = format!("{}--{}", key.session, key.agent);
    let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect();
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    root(inner).join(format!("{safe}.{}.{stamp}.{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)))
}

/// The hosts left for conversation `key`, by folder.
fn hosts_of(inner: &Inner, key: &ConvKey) -> Vec<(PathBuf, Meta)> {
    let Ok(entries) = std::fs::read_dir(root(inner)) else { return Vec::new() };
    entries
        .flatten()
        .map(|e| e.path())
        .filter_map(|dir| read_meta(&dir).map(|meta| (dir, meta)))
        .filter(|(_, meta)| meta.session == key.session && meta.terminal.as_deref() == Some(key.agent.as_str()))
        .collect()
}

/// Starts `argv` under a host for conversation `key`. `prepare` sets the working folder and the environment, as for a child.
/// A host left from an earlier process of the same conversation ends first.
#[cfg(unix)]
pub(super) fn start(
    inner: &Inner,
    key: &ConvKey,
    agent: Agent,
    argv: &[String],
    history: (Option<String>, u64),
    replaces: Option<Replaces>,
    prepare: impl FnOnce(&mut std::process::Command),
) -> std::io::Result<Started> {
    use std::os::unix::fs::DirBuilderExt;
    // A conversation runs one process: one a stop did not end yet must not answer beside the new one, nor write the record it reads.
    for (dir, old) in hosts_of(inner, key) {
        end(&dir, old.pid);
    }
    wait_for_ends(inner, key).map_err(|e| std::io::Error::other(e.message))?;
    let dir = folder(inner, key);
    std::fs::create_dir_all(root(inner))?;
    std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
    make_fifo(&dir.join("in"))?;
    std::fs::write(dir.join("out"), "")?;
    own(&dir)?;
    // Read and write, so the open never waits for the host's end: a FIFO opened for writing alone blocks until a
    // reader comes.
    let stdin = std::fs::OpenOptions::new().read(true).write(true).open(dir.join("in"))?;
    let mut command = host_command(&dir, argv)?;
    prepare(&mut command);
    let mut child = match spawn::spawn(&mut command) {
        Ok(child) => child,
        Err(e) => {
            remove_folder(&dir);
            return Err(e);
        }
    };
    let pid = child.id();
    // The host is this daemon's child until the daemon ends: something has to reap it.
    std::thread::Builder::new().name("conversation-host-reaper".into()).spawn(move || drop(child.wait()))?;
    let meta = Meta {
        session: key.session.clone(),
        terminal: Some(key.agent.clone()),
        agent: agent.as_str().to_owned(),
        pid,
        history_id: history.0,
        history_len: history.1,
        replay_from: 0,
        keeps_times: true,
        replaces,
        started_by: std::process::id(),
    };
    write_meta(&dir, &meta)?;
    let fifo = dir.join("in");
    let link = Link::new(dir, 0);
    let stdin = Pipe::fifo(stdin, &fifo).and_then(|pipe| AgentInput::new(pipe, Some(link.clone()), false, inner.options.agent_patience.input()));
    let stdin = stdin.inspect_err(|_| end(&link.dir, pid))?;
    Ok(Started { stdin, pid, link })
}

#[cfg(not(unix))]
pub(super) fn start(_: &Inner, _: &ConvKey, _: Agent, _: &[String], _: (Option<String>, u64), _: Option<Replaces>, _: impl FnOnce(&mut std::process::Command)) -> std::io::Result<Started> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "agents run hosted only on Unix"))
}

/// The host in `dir` for the agent `argv`. It has the agent's FIFO open from its first moment, as its stdin, which it never reads: a FIFO
/// that no process has open drops what is in it, and the daemon can write and end before the shell runs `HOST`. It leads a process group,
/// since `HOST` ends the whole group it is in.
#[cfg(unix)]
fn host_command(dir: &Path, argv: &[String]) -> std::io::Result<std::process::Command> {
    let mut command = std::process::Command::new("/bin/sh");
    command.arg("-c").arg(HOST).arg("sh").arg(dir).arg(ORPHAN_SECS.to_string()).args(argv);
    command.stdin(std::fs::OpenOptions::new().read(true).write(true).open(dir.join("in"))?);
    command.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    super::group::own_group(&mut command);
    Ok(command)
}

#[cfg(unix)]
fn make_fifo(path: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(std::io::Error::other)?;
    // SAFETY: mkfifo reads a NUL-terminated path and a mode.
    if unsafe { libc::mkfifo(path.as_ptr(), 0o600) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Marks this daemon as the host's owner, so its watcher knows a live daemon still reads it.
fn own(dir: &Path) -> std::io::Result<()> {
    std::fs::write(dir.join("owner"), format!("{}\n", std::process::id()))
}

fn read_meta(dir: &Path) -> Option<Meta> {
    serde_json::from_slice(&std::fs::read(dir.join("meta.json")).ok()?).ok()
}

fn write_meta(dir: &Path, meta: &Meta) -> std::io::Result<()> {
    crate::paths::write_atomic(&dir.join("meta.json"), serde_json::to_vec(meta).expect("meta is JSON"))
}

fn end_switch(dir: &Path) {
    let Some(meta) = read_meta(dir).filter(|meta| meta.replaces.is_some()) else { return };
    if let Err(e) = write_meta(dir, &Meta { replaces: None, ..meta }) {
        tracing::warn!(dir = %dir.display(), "cannot keep that the switch to the agent is over: {e}");
    }
}

/// Whether process `pid` still runs.
pub(super) fn alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        let Ok(pid) = libc::pid_t::try_from(pid) else { return false };
        // SAFETY: signal 0 only checks that the process exists.
        unsafe { libc::kill(pid, 0) == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM) }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

/// How long an agent gets to end by itself after its SIGTERM.
const GRACE: std::time::Duration = std::time::Duration::from_secs(2);
/// How long to wait for one that is ending: its time, and a moment for the kill.
const ENDS_WITHIN: std::time::Duration = std::time::Duration::from_secs(3);
const END_POLL: std::time::Duration = std::time::Duration::from_millis(10);

/// Asks the group of the host in `dir` to end, then kills what is left of it: once the agent ended, or when its time is over. The mark
/// tells a later daemon that this agent is no longer the conversation's. An end that is under way already goes on as it is.
pub(super) fn end(dir: &Path, pid: u32) {
    let marked = std::fs::OpenOptions::new().write(true).create_new(true).open(ending(dir));
    if marked.is_err_and(|e| e.kind() == std::io::ErrorKind::AlreadyExists) {
        return;
    }
    ask_to_end(pid);
    finish_end(dir.to_owned(), pid);
}

/// Removes the folder of a host that ended. Its `meta.json` goes first: without the `ending` mark, which could go before it, the folder would
/// read as one of an agent that runs.
fn remove_folder(dir: &Path) {
    let _ = std::fs::remove_file(dir.join("meta.json"));
    let _ = std::fs::remove_dir_all(dir);
}

/// Sends the host's group a SIGTERM.
fn ask_to_end(pid: u32) {
    #[cfg(unix)]
    if let Ok(group) = libc::pid_t::try_from(pid) {
        // SAFETY: killpg takes plain integers; it fails with ESRCH when the group is gone.
        unsafe {
            libc::killpg(group, libc::SIGTERM);
        }
    }
    #[cfg(not(unix))]
    let _ = pid;
}

fn ending(dir: &Path) -> PathBuf {
    dir.join("ending")
}

/// The part of `end` after its SIGTERM.
fn finish_end(dir: PathBuf, pid: u32) {
    std::thread::spawn(move || {
        wait_ended(pid, std::time::Instant::now() + GRACE, || false);
        super::group::kill(pid);
        remove_folder(&dir);
    });
}

fn wait_ended(pid: u32, deadline: std::time::Instant, gives_up: impl Fn() -> bool) {
    while alive(pid) && std::time::Instant::now() < deadline && !gives_up() {
        std::thread::sleep(END_POLL);
    }
}

/// Waits for the agent processes of conversation `key` that are ending: until then they write the record that the next one reads. It fails
/// when the daemon stops first: a process that starts then would run beside one that is ending.
pub(super) fn wait_for_ends(inner: &Inner, key: &ConvKey) -> Result<(), RpcError> {
    wait_for_marked(inner, hosts_of(inner, key).into_iter().map(|(dir, meta)| (dir, meta.pid)))
}

/// As `wait_for_ends`, for every agent of `session`.
pub(super) fn wait_for_session_ends(inner: &Inner, session: &str) -> Result<(), RpcError> {
    wait_for_marked(inner, of_session(inner, session))
}

fn wait_for_marked(inner: &Inner, hosts: impl IntoIterator<Item = (PathBuf, u32)>) -> Result<(), RpcError> {
    let deadline = std::time::Instant::now() + ENDS_WITHIN;
    let stopping = || inner.stopping.load(Ordering::SeqCst);
    for (_, pid) in hosts.into_iter().filter(|(dir, _)| ending(dir).exists()) {
        wait_ended(pid, deadline, stopping);
        if stopping() {
            return Err(RpcError::new(ErrorKind::Unavailable, "the daemon is stopping"));
        }
        // What the agent ran can outlive it for a moment, and must not write in a folder that goes next.
        super::group::kill(pid);
    }
    Ok(())
}

/// Ends every hosted agent of `session` on disk, the ones this daemon holds and any it does not (a process that
/// started while the session stopped, or one an earlier daemon left), so no later daemon takes them over.
pub(super) fn end_session(inner: &Inner, session: &str) {
    end_all(of_session(inner, session));
}

/// The folder and the pid of each agent process of `session`.
pub(super) fn of_session(inner: &Inner, session: &str) -> Vec<(PathBuf, u32)> {
    let Ok(entries) = std::fs::read_dir(root(inner)) else { return Vec::new() };
    entries.flatten().map(|e| e.path()).filter_map(|dir| read_meta(&dir).filter(|meta| meta.session == session).map(|meta| (dir, meta.pid))).collect()
}

pub(super) fn end_all(hosted: Vec<(PathBuf, u32)>) {
    for (dir, pid) in hosted {
        end(&dir, pid);
    }
}

/// How long the tail waits between looks at a quiet log, from a fresh write to a long quiet.
const NAP_MIN: std::time::Duration = std::time::Duration::from_millis(10);
const NAP_MAX: std::time::Duration = std::time::Duration::from_millis(200);
/// How much of the agent's stderr an error shows.
const ERR_TAIL: u64 = 4096;

/// What the earlier daemons sent a hosted agent, from their notes.
#[derive(Default)]
pub(super) struct SentBefore {
    /// The method of each request, with the log offset it was noted at.
    requests: Vec<(u64, String)>,
    nothing: bool,
    /// The last of them, when it goes out again (`read_noted`).
    pub(super) again: Option<serde_json::Value>,
}

impl SentBefore {
    fn of(noted: &std::collections::VecDeque<Noted>, again: Option<serde_json::Value>, from: u64, replay_to: u64) -> SentBefore {
        let sent = || noted.iter().filter_map(|n| Some((n.at, n.sent.as_ref()?)));
        SentBefore {
            requests: sent().filter_map(|(at, record)| Some((at, record["method"].as_str()?.to_owned()))).collect(),
            // An agent that wrote something, or whose first notes are compacted away, had its first request.
            again,
            nothing: from == 0 && replay_to == 0 && sent().next().is_none(),
        }
    }

    /// The request that goes out again is an ACP load, whose history an agent that had it after all would replay a second time.
    pub(super) fn loads_again(&self) -> bool {
        self.again.as_ref().is_some_and(|request| request["method"] == "session/load")
    }

    fn opened_new(&self) -> bool {
        self.requests.iter().any(|(_, method)| method == "thread/start" || method == "session/new")
    }

    /// No daemon sent the agent anything yet.
    pub(super) fn nothing(&self) -> bool {
        self.nothing
    }

    /// Whether a daemon sent a request like `request` once it had read the log up to `at`. A later daemon sends an owed one at a later offset.
    pub(super) fn has(&self, at: u64, request: &serde_json::Value) -> bool {
        self.requests.iter().any(|(sent, method)| *sent >= at && request["method"] == method.as_str())
    }
}

/// Follows a hosted agent's log from its start and applies each record to generation `generation` of
/// conversation `key`. For an agent an earlier daemon started, records before `replay_to` came while no daemon read
/// them, so they apply as a replay, with what that daemon noted put back where it came. The notes replay even when the
/// log is empty: a codex that had not answered its handshake yet still needs the request it answers. Ends when the agent ends, and removes the host's folder; a daemon
/// that stops leaves it for the next one.
pub(super) fn tail(inner: &Arc<Inner>, key: &ConvKey, generation: u64, link: &Link, pid: u32, replay_to: Option<u64>) {
    use std::io::Read;
    let dir = &link.dir;
    let mut replaying = replay_to.is_some();
    let replay_to = replay_to.unwrap_or(0);
    let from = link.from.load(Ordering::SeqCst);
    let (mut noted, again) = if replaying { read_noted(dir, from) } else { Default::default() };
    let sent_before = SentBefore::of(&noted, again, from, replay_to);
    if sent_before.opened_new() {
        super::opened_new(inner, key, generation);
    }
    let opened = std::fs::File::open(dir.join("out")).and_then(|mut log| {
        std::io::Seek::seek(&mut log, std::io::SeekFrom::Start(from))?;
        Ok(log)
    });
    // Taken before the replay: the agent can write on meanwhile.
    let last_write = std::fs::metadata(dir.join("out")).and_then(|m| m.modified()).ok().and_then(super::epoch_ms);
    let mut log = match opened {
        Ok(log) => log,
        Err(e) => {
            super::process_ended(inner, key, generation, true, &format!("the agent's output is gone: {e}"));
            end(dir, pid);
            return;
        }
    };
    let (mut applied, mut pending, mut dropped) = (from, Vec::<u8>::new(), 0usize);
    let mut buf = vec![0u8; 64 * 1024];
    let mut nap = NAP_MIN;
    let mut exit: Option<Option<i32>> = None;
    if replaying && read_meta(dir).is_some_and(|meta| meta.keeps_times) && noted.iter().all(|n| n.time.is_none()) {
        super::replay_time(inner, key, generation, None, last_write);
    }
    let catch_up = |noted: &mut std::collections::VecDeque<Noted>, upto: Option<u64>| {
        let mut sent = None;
        while let Some(next) = noted.front().filter(|n| upto.is_none_or(|at| n.at <= at)) {
            if let Some(item) = &next.item {
                super::restore_item(inner, key, generation, item, next.draft.as_ref());
            }
            if let Some(id) = &next.last {
                super::row_last(inner, key, generation, id);
            }
            if let Some(id) = &next.message {
                super::message_arrived(inner, key, generation, id, sent.as_ref());
            } else if let Some(record) = sent.as_ref().filter(|_| next.wrote) {
                super::went_again(inner, key, generation, record);
            }
            if let Some(id) = &next.gone {
                super::message_gone(inner, key, generation, id);
            }
            if let Some(record) = &next.sent {
                super::replay_sent(inner, key, generation, record);
            }
            if let Some(time) = next.time {
                // After the last time an earlier daemon kept, no daemon saw the records come.
                let unseen = noted.iter().skip(1).all(|n| n.time.is_none()).then_some(last_write).flatten();
                super::replay_time(inner, key, generation, Some(time), unseen);
            }
            sent = noted.pop_front().and_then(|note| note.sent).or(sent);
        }
    };
    loop {
        if inner.stopping.load(Ordering::SeqCst) {
            return;
        }
        let n = log.read(&mut buf).unwrap_or(0);
        if n > 0 {
            nap = NAP_MIN;
            pending.extend_from_slice(&buf[..n]);
            while let Some(end) = pending.iter().position(|b| *b == b'\n') {
                if replaying {
                    catch_up(&mut noted, Some(applied));
                }
                let line: Vec<u8> = pending.drain(..=end).collect();
                let next = applied + line.len() as u64;
                let applied_ok = with_reply_offset(applied, || super::apply_line(inner, key, generation, &line, || link.applied.store(next, Ordering::SeqCst)));
                dropped += usize::from(!applied_ok);
                if let Some(hook) = &inner.options.replay_hook {
                    if let Ok(record) = serde_json::from_slice::<serde_json::Value>(&line) {
                        hook(&record);
                    }
                }
                applied = next;
                if replaying && applied >= replay_to {
                    catch_up(&mut noted, None);
                    replaying = false;
                    super::caught_up(inner, key, generation, &sent_before);
                }
            }
            continue;
        }
        if replaying {
            catch_up(&mut noted, None);
            replaying = false;
            super::caught_up(inner, key, generation, &sent_before);
        }
        if exit.is_some() {
            break;
        }
        // Looked at after an empty read and before one more: the host writes the exit code only once the agent and
        // its writes to the log are done.
        if let Some(code) = exit_code(dir) {
            exit = Some(code);
            continue;
        }
        if !alive(pid) {
            exit = Some(None);
            continue;
        }
        std::thread::sleep(nap);
        nap = (nap * 2).min(NAP_MAX);
    }
    if dropped > 0 {
        tracing::info!(conversation = %key.address(), dropped, "the agent printed lines on stdout that are not JSON records");
    }
    let failed = exit.flatten() != Some(0);
    let tail = if failed { err_tail(dir) } else { String::new() };
    super::process_ended(inner, key, generation, failed, &tail);
    // Whatever the agent started may still run in its group.
    super::group::kill(pid);
    remove_folder(dir);
}

/// The exit code the host wrote: Some(None) for one that does not parse.
fn exit_code(dir: &Path) -> Option<Option<i32>> {
    std::fs::read_to_string(dir.join("exit")).ok().map(|text| text.trim().parse().ok())
}

fn err_tail(dir: &Path) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(dir.join("err")) else { return String::new() };
    let len = file.metadata().map_or(0, |m| m.len());
    let _ = file.seek(SeekFrom::Start(len.saturating_sub(ERR_TAIL)));
    let mut bytes = Vec::new();
    let _ = file.read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).trim().to_owned()
}

/// A hosted agent a stopped daemon left, found again.
pub(super) struct Found {
    pub meta: Meta,
    pub link: Link,
    pub stdin: AgentInput,
    /// The last daemon stopped inside a record, so its pipe may hold the start of a line.
    pub torn: bool,
    /// The log's length when found: what came before is a replay.
    pub replay_to: u64,
}

/// Gives a host that an earlier daemon started before agents had names the name of the session's oldest agent that is not closed. Answers whether it changed.
fn name_legacy_host(meta: &mut Meta, rows: &[sessions::AgentRecord]) -> bool {
    if meta.terminal.is_some() {
        return false;
    }
    meta.terminal = rows.iter().filter(|row| row.state != AgentState::Closed).min_by_key(|row| (row.created_at, row.name.as_str())).map(|row| row.name.clone());
    meta.terminal.is_some()
}

/// Whether a message for agent `key` is in the notes of a process it has.
pub(super) fn was_sent_a_message(inner: &Inner, key: &ConvKey) -> bool {
    hosts_of(inner, key).iter().filter(|(dir, _)| !ending(dir).exists()).any(|(dir, _)| read_noted(dir, 0).0.iter().any(|noted| noted.draft.is_some()))
}

/// Ends the hosted agents that must not run on because a restart cut off the switch from one to the other, and closes the rows of the new
/// ones among them.
fn end_cut_switches(inner: &Arc<Inner>, dirs: &[PathBuf]) {
    let hosts: Vec<(&PathBuf, Meta)> = dirs.iter().filter_map(|dir| Some((dir, read_meta(dir)?))).collect();
    let mut ended = std::collections::HashSet::new();
    for (dir, meta) in &hosts {
        // One that a daemon told to end has no say: the agent may have been opened again since. The rows alone still settle its switch
        // (`settle_conversations`, `agent_rows::close_cut_off`), and an old agent whose row is closed ends when it is taken over.
        let Some(replaces) = meta.replaces.as_ref().filter(|_| !ending(dir).exists()) else { continue };
        let owner = std::fs::read_to_string(dir.join("owner")).ok().and_then(|owner| owner.trim().parse().ok());
        if owner == Some(meta.started_by) {
            let rows = agent_rows::rows(&inner.state(), &meta.session);
            match replaces.who_stays(&rows) {
                Stays::Old => {
                    if let Some(new) = &meta.terminal {
                        super::cut_switch::close_new(inner, &meta.session, new);
                    }
                    ended.insert((meta.session.clone(), meta.terminal.clone()));
                }
                Stays::New => drop(ended.insert((meta.session.clone(), Some(replaces.agent.clone())))),
                Stays::Both => {}
            }
        }
    }
    for (dir, meta) in hosts.iter().filter(|(_, meta)| ended.contains(&(meta.session.clone(), meta.terminal.clone()))) {
        tracing::info!(session = %meta.session, agent = meta.terminal.as_deref().unwrap_or("-"), "a restart cut off a switch: this agent's process ends");
        if let Some(hook) = &inner.options.agent_start_hook {
            hook(crate::AgentStartStep::EndingCutSwitch);
        }
        end(dir, meta.pid);
    }
    // Last, so that a daemon that is gone before it ended them leaves the decision to the next one.
    hosts.iter().for_each(|(dir, _)| end_switch(dir));
}

/// Takes over every hosted agent an earlier daemon of this home left running, and clears the folders of the ones that
/// ended while no daemon ran: their transcripts hold what they did.
pub(crate) fn reattach_all(inner: &Arc<Inner>) {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root(inner)).into_iter().flatten().flatten().map(|e| e.path()).collect();
    dirs.sort_by_key(|dir| std::fs::metadata(dir).and_then(|m| m.modified()).ok());
    // Newest first: a conversation whose stopped process had not ended yet takes over its newest one only.
    dirs.reverse();
    end_cut_switches(inner, &dirs);
    let mut taken = std::collections::HashSet::new();
    for dir in dirs {
        let Some(mut meta) = read_meta(&dir) else {
            // A host that never got its meta file: its watcher ends it once the folder goes.
            remove_folder(&dir);
            continue;
        };
        let rows = agent_rows::rows(&inner.state(), &meta.session);
        if name_legacy_host(&mut meta, &rows)
            && let Err(e) = write_meta(&dir, &meta)
        {
            tracing::warn!(session = %meta.session, "cannot name the agent a hosted conversation runs for: {e}");
        }
        if exit_code(&dir).is_some() || !alive(meta.pid) {
            super::group::kill(meta.pid);
            remove_folder(&dir);
            continue;
        }
        if ending(&dir).exists() {
            // The last daemon sent the SIGTERM and is gone. Nothing says when, so the agent gets its time from now. One that was left
            // stopped stays so until the kill: awake, it could read a message that shows as not sent.
            finish_end(dir, meta.pid);
            continue;
        }
        if !taken.insert((meta.session.clone(), meta.terminal.clone())) {
            end(&dir, meta.pid);
            continue;
        }
        // The last daemon can have ended while it held the agent still (`Frozen`).
        super::group::go_on(meta.pid);
        let found = own(&dir).and_then(|()| {
            let fifo = std::fs::OpenOptions::new().read(true).write(true).open(dir.join("in"))?;
            // A newline ends the cut record as one bad line the agent drops, instead of a bad start on the next one. The
            // input writes it: the pipe can still be full of that record, and a wait here would hold up the daemon's start.
            let torn = cut_mid_record(&dir);
            if torn {
                tracing::warn!(session = %meta.session, agent = %meta.agent, "the last daemon stopped while it sent the agent a record; ending that line");
            }
            let replay_to = std::fs::metadata(dir.join("out"))?.len();
            let link = Link::new(dir.clone(), meta.replay_from);
            let stdin = AgentInput::new(Pipe::fifo(fifo, &dir.join("in"))?, Some(link.clone()), torn, inner.options.agent_patience.input())?;
            Ok(Found { meta: meta.clone(), stdin, torn, link, replay_to })
        });
        let taken = found.map_err(|e| e.to_string()).and_then(|found| super::reattach(inner, found));
        if let Err(e) = taken {
            tracing::warn!(session = %meta.session, agent = %meta.agent, "cannot take over the conversation's running agent, so it ends: {e}");
            end(&dir, meta.pid);
        }
    }
    super::cut_switch::settle_conversations(inner);
}

#[cfg(test)]
mod tests {
    use ktrlr_ops::agent::conversation::AgentView;
    use sessions::{AgentState, Timestamp};

    use super::*;

    fn meta(terminal: Option<&str>) -> Meta {
        Meta {
            session: "s-1".into(),
            terminal: terminal.map(str::to_owned),
            agent: "claude".into(),
            pid: 1,
            history_id: None,
            history_len: 0,
            replay_from: 0,
            keeps_times: true,
            replaces: None,
            started_by: 1,
        }
    }

    fn agent(name: &str, state: AgentState, at: i64) -> sessions::AgentRecord {
        sessions::AgentRecord { state, created_at: Timestamp(at), ..agent_rows::new_row("s-1", name, name, None, AgentView::Conversation) }
    }

    /// The daemon writes the first request as soon as it started the host, and can end before the host's shell runs.
    #[cfg(unix)]
    #[test]
    fn what_a_daemon_wrote_before_its_host_ran_reaches_the_agent_when_the_daemon_is_gone() {
        use std::io::{Read, Write};
        use std::os::fd::AsRawFd;
        use std::os::unix::process::CommandExt;
        let dir = tempfile::tempdir().unwrap();
        make_fifo(&dir.path().join("in")).unwrap();
        own(dir.path()).unwrap();
        let open = || std::fs::OpenOptions::new().read(true).write(true).open(dir.path().join("in")).unwrap();
        let agent = r#": > "$0"; read -r line; printf '%s' "$line""#;
        let up = dir.path().join("up");
        let mut command = host_command(dir.path(), &["/bin/sh".into(), "-c".into(), agent.into(), up.to_string_lossy().into_owned()]).unwrap();
        let (mut held, holds) = std::io::pipe().unwrap();
        let (gate, mut opens) = std::io::pipe().unwrap();
        let (holds_fd, gate_fd, opens_fd) = (holds.as_raw_fd(), gate.as_raw_fd(), opens.as_raw_fd());
        // The child waits on a pipe, not in a SIGSTOP: a SIGCONT that comes before the stop is lost, and the child would stop for good
        // and keep every other spawn of the test process waiting. It closes its own copy of `opens`, so it also goes on when the
        // test ends early.
        // SAFETY: write, close and read are async-signal-safe, and the pipes are open until the spawn returns.
        unsafe {
            command.pre_exec(move || {
                let mut byte = [0u8];
                libc::write(holds_fd, byte.as_ptr().cast(), 1);
                libc::close(opens_fd);
                libc::read(gate_fd, byte.as_mut_ptr().cast(), 1);
                Ok(())
            });
        }
        // The spawn returns only once the host runs.
        let spawning = std::thread::spawn(move || {
            let child = spawn::spawn(&mut command).unwrap();
            drop((holds, gate));
            child
        });
        held.read_exact(&mut [0]).unwrap();
        let mut daemon = open();
        daemon.write_all(b"first\n").unwrap();
        drop(daemon);
        opens.write_all(&[0]).unwrap();
        let mut child = spawning.join().unwrap();
        test_support::wait_for("the agent to run", || up.exists());
        // An agent that got nothing would wait for good.
        open().write_all(b"second\n").unwrap();
        child.wait().unwrap();
        assert_eq!(std::fs::read_to_string(dir.path().join("out")).unwrap(), "first");
    }

    /// The daemon can end right after its SIGTERM: then nobody but the host is left to kill the agent.
    #[cfg(unix)]
    #[test]
    fn a_host_kills_an_agent_that_does_not_end_when_the_daemon_that_asked_it_to_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        make_fifo(&dir.path().join("in")).unwrap();
        // This process stands for a live daemon, so only the mark tells the host to end the agent.
        own(dir.path()).unwrap();
        let up = dir.path().join("up");
        let agent = r#"trap '' TERM; : > "$0"; while :; do sleep 0.05; done"#;
        let mut command = host_command(dir.path(), &["/bin/sh".into(), "-c".into(), agent.into(), up.to_string_lossy().into_owned()]).unwrap();
        let mut child = spawn::spawn(&mut command).unwrap();
        test_support::wait_for("the agent to run", || up.exists());
        std::fs::write(ending(dir.path()), "").unwrap();
        ask_to_end(child.id());
        let ended = test_support::wait_for_some("the host to end its group", || child.try_wait().unwrap());
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(ended.signal(), Some(libc::SIGKILL));
    }

    #[cfg(unix)]
    #[test]
    fn a_host_outlives_its_agent_at_a_sigterm_and_keeps_how_it_ended() {
        let dir = tempfile::tempdir().unwrap();
        make_fifo(&dir.path().join("in")).unwrap();
        own(dir.path()).unwrap();
        let up = dir.path().join("up");
        let agent = r#"trap 'echo last words; exit 7' TERM; : > "$0"; while :; do sleep 0.05; done"#;
        let mut command = host_command(dir.path(), &["/bin/sh".into(), "-c".into(), agent.into(), up.to_string_lossy().into_owned()]).unwrap();
        let mut child = spawn::spawn(&mut command).unwrap();
        test_support::wait_for("the agent to run", || up.exists());
        ask_to_end(child.id());
        child.wait().unwrap();
        crate::conversation::group::kill(child.id());
        assert_eq!(exit_code(dir.path()), Some(Some(7)));
        assert_eq!(std::fs::read_to_string(dir.path().join("out")).unwrap(), "last words\n");
    }

    /// Without its `ending` mark a folder with a `meta.json` is one of an agent that runs.
    #[cfg(unix)]
    #[test]
    fn a_folder_that_is_half_removed_names_no_agent() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("host");
        let stuck = dir.join("stuck");
        std::fs::create_dir_all(&stuck).unwrap();
        std::fs::write(stuck.join("file"), "").unwrap();
        std::fs::set_permissions(&stuck, std::fs::Permissions::from_mode(0o500)).unwrap();
        write_meta(&dir, &meta(Some("pi"))).unwrap();
        std::fs::write(ending(&dir), "").unwrap();
        remove_folder(&dir);
        let is_half_removed = stuck.exists();
        std::fs::set_permissions(&stuck, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(is_half_removed && read_meta(&dir).is_none());
    }

    #[test]
    fn a_host_started_for_the_main_agent_is_named_after_the_oldest_agent_that_is_not_closed() {
        let rows = [agent("claude", AgentState::Closed, 1), agent("pi", AgentState::Running, 3), agent("codex", AgentState::Running, 2)];
        let mut legacy = meta(None);
        assert!(name_legacy_host(&mut legacy, &rows));
        assert_eq!(legacy.terminal.as_deref(), Some("codex"));

        let mut named = meta(Some("pi"));
        assert!(!name_legacy_host(&mut named, &rows), "a host that names its agent is left as it is");
        assert_eq!(named.terminal.as_deref(), Some("pi"));

        let mut alone = meta(None);
        assert!(!name_legacy_host(&mut alone, &rows[..1]), "a session with no agent left to name has nothing to give it");
        assert_eq!(alone.terminal, None);
    }
}
